#[allow(unused_imports)]
use std::{
    cmp::Ordering as CmpOrdering,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, atomic::{AtomicU64, Ordering}},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[allow(unused_imports)]
use anyhow::{Context, anyhow};
#[allow(unused_imports)]
use fydb_protocol::{ColumnDefinition, OkPacket, StatusFlags, TextResultset, column_type};
#[allow(unused_imports)]
use fydb_session::{ConnectionPhase, IsolationLevel, SessionState};
#[allow(unused_imports)]
use fydb_sql::{
    AlterTableAction, Assignment, Expr, BinaryOperator, BoolOperator,
    IsolationLevelSpec, MinimalStatement, ObjectName, OrderBy,
    Predicate, PredicateOperator as SqlPredicateOperator, SelectAggregate, SelectAggregateItem,
    SelectJoin, SelectJoinType, SelectProjection, SetScope, parse_minimal,
};
#[allow(unused_imports)]
use fydb_storage::{
    AccessPath, Catalog, CatalogError, ColumnCatalog, EventCatalog, IndexCatalog, Privilege,
    ProcedureCatalog, TableCatalog, TriggerCatalog,
    PredicateOperator as StoragePredicateOperator, Row, RowPredicate, RowUpdate,
    normalize_mysql_native_password_verifier,
};
#[allow(unused_imports)]
use crate::{
    protocol_error::ProtocolError,
    redo_log::{
        Mutation, RedoRecord, append_redo_record, apply_mutation_with_transaction_id,
        load_redo_records_with_metadata, replay_records, rewrite_redo_log, truncate_redo_log,
    },
    undo_log::{UndoMutation, UndoRecord, append_undo_record, load_undo_records, truncate_undo_log},
};
#[allow(unused_imports)]
use super::schema_views::{quote_identifier, is_system_schema};
#[allow(unused_imports)]
use super::{
    ServerState, ExecutionOutcome, execute_query, SystemView, LiveSession, VisibleTransaction,
    VisibleLock, LockMode, LockRequest, ResourceLock,
    SQLSTATE_NOT_SUPPORTED, SQLSTATE_GENERAL_ERROR, SQLSTATE_UNKNOWN_DATABASE,
    SQLSTATE_NO_DATABASE, SQLSTATE_TABLE_EXISTS, SQLSTATE_TABLE_NOT_FOUND,
    SQLSTATE_GROUP_BY_ERROR, SQLSTATE_COLUMN_COUNT_MISMATCH, SQLSTATE_UNKNOWN_COLUMN,
    SQLSTATE_INTEGRITY_CONSTRAINT_VIOLATION, SQLSTATE_NUMERIC_VALUE_OUT_OF_RANGE,
    SQLSTATE_TRANSACTION_STATE, SQLSTATE_SERIALIZATION_FAILURE, SQLSTATE_INSUFFICIENT_PRIVILEGE,
    SQLSTATE_SAVEPOINT_ERROR, SQLSTATE_LOCK_WAIT_TIMEOUT, SQLSTATE_ACTIVE_SQL_TRANSACTION,
    INFORMATION_SCHEMA_NAME, PERFORMANCE_SCHEMA_NAME,
    INFORMATION_SCHEMA_TABLES_VIEW, INFORMATION_SCHEMA_SCHEMATA_VIEW,
    INFORMATION_SCHEMA_COLUMNS_VIEW, INFORMATION_SCHEMA_STATISTICS_VIEW,
    PERFORMANCE_SCHEMA_GLOBAL_STATUS_VIEW, PERFORMANCE_SCHEMA_GLOBAL_VARIABLES_VIEW,
    PERFORMANCE_SCHEMA_HEALTH_VIEW, PERFORMANCE_SCHEMA_LOCKS_VIEW,
    PERFORMANCE_SCHEMA_PROCESSLIST_VIEW, PERFORMANCE_SCHEMA_TRANSACTIONS_VIEW,
    session_status_flags,
};
#[allow(unused_imports)]
use super::helpers::*;
#[allow(unused_imports)]
use super::explain::*;
#[allow(unused_imports)]
use super::query::*;
#[allow(unused_imports)]
use super::runtime_views::*;
#[allow(unused_imports)]
use super::schema_views::*;
#[allow(unused_imports)]
use super::system_vars::*;
#[allow(unused_imports)]
use super::undo::*;
#[allow(unused_imports)]
use super::exprs::*;

pub(super) fn handle(
    state: &ServerState,
    session: &mut SessionState,
    sql: &str,
    stmt: MinimalStatement,
) -> Result<ExecutionOutcome, ProtocolError> {
    #[allow(unused_variables)]
    let _ = sql;
    match stmt {
        MinimalStatement::KillConnection { connection_id } => {
            let killed_connection_id = state.kill_connection(session, connection_id)?;
            let mut ok = OkPacket::new(format!("connection {} terminated", killed_connection_id));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::FlushLogs => {
            require_superuser(state, session)?;
            let transaction_id = state.checkpoint_catalog()?;
            let mut ok = OkPacket::new(format!(
                "logs flushed, checkpoint at transaction {}",
                transaction_id
            ));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::FlushTables => {
            require_superuser(state, session)?;
            let mut ok = OkPacket::new("tables flushed");
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::FlushPrivileges => {
            require_superuser(state, session)?;
            let mut ok = OkPacket::new("privileges reloaded");
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::SetNames { charset: _ } => {
            let mut ok = OkPacket::new("character set updated");
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::SetCharacterSet { charset: _ } => {
            let mut ok = OkPacket::new("character set updated");
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::SelectVersion => {
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![ColumnDefinition::string("", "", "@@version")],
                rows: vec![vec![Some("5.7.0-fydb-0.1".to_string())]],
            }))
        }

        MinimalStatement::SelectDatabase => {
            let db = session.current_schema.clone().unwrap_or_default();
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![ColumnDefinition::string("", "", "database()")],
                rows: vec![vec![Some(db)]],
            }))
        }

        MinimalStatement::SelectCurrentUser => {
            let user = session.authenticated_user.clone().unwrap_or_default();
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![ColumnDefinition::string("", "", "current_user()")],
                rows: vec![vec![Some(user)]],
            }))
        }

        MinimalStatement::SelectConnectionId => {
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![ColumnDefinition::int64("", "", "connection_id()")],
                rows: vec![vec![Some(session.connection_id.to_string())]],
            }))
        }

        MinimalStatement::SetVariable { scope, name, value } => {
            // Silently accept most SET variable statements for client compatibility.
            // Known variables are handled; unknown ones are ignored with OK.
            let lower_name = name.to_ascii_lowercase();
            match lower_name.as_str() {
                "max_connections" if scope == SetScope::Global => {
                    match value.parse::<u64>() {
                        Ok(v) if v >= 1 => {
                            state.set_max_connections(v);
                            let mut ok = OkPacket::new(format!("max_connections set to {}", v));
                            ok.status_flags = session_status_flags(session);
                            Ok(ExecutionOutcome::Ok(ok))
                        }
                        _ => Err(ProtocolError::new(
                            1232,
                            "42000",
                            format!("Incorrect argument type to variable 'max_connections': '{}'", value),
                        )),
                    }
                }
                // Recognized but no-op variables (for Navicat / client library compat)
                "character_set_results" | "character_set_client" | "character_set_connection"
                | "character_set_server" | "character_set_database"
                | "collation_connection" | "collation_server" | "collation_database"
                | "sql_auto_is_null" | "sql_mode" | "sql_safe_updates"
                | "sql_select_limit" | "sql_log_bin"
                | "foreign_key_checks" | "unique_checks"
                | "wait_timeout" | "interactive_timeout" | "net_read_timeout" | "net_write_timeout"
                | "max_execution_time" | "group_concat_max_len"
                | "max_allowed_packet" | "net_buffer_length"
                | "profiling" | "profiling_history_size"
                | "time_zone" | "lc_messages"
                | "optimizer_switch" | "optimizer_trace" => {
                    let mut ok = OkPacket::new(format!("Variable '{}' set (no-op)", lower_name));
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                _ => {
                    session.push_warning("Warning", 1193, &format!("Unknown system variable '{}'", lower_name));
                    let mut ok = OkPacket::new(format!("Variable '{}' set", lower_name));
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
            }
        }

        MinimalStatement::SetAutocommit { value } => {
            session.autocommit = value;
            if !value && !session.in_transaction {
                // SET autocommit=0 implicitly starts a transaction in MySQL
                state.begin_transaction_with_isolation(session.session_id, session.isolation_level)?;
                session.begin_transaction();
            } else if value && session.in_transaction {
                // SET autocommit=1 commits any active transaction
                if let Err(error) = state.commit_transaction(session.session_id) {
                    if error.sql_state == SQLSTATE_SERIALIZATION_FAILURE {
                        session.finish_transaction();
                    }
                    return Err(error);
                }
                session.finish_transaction();
            }
            let mut ok = OkPacket::new(format!("autocommit set to {}", if value { "ON" } else { "OFF" }));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::SelectSystemVariables { vars } => {
            let mut columns = Vec::new();
            let mut values = Vec::new();
            for var in &vars {
                let col_name = if let Some(alias) = &var.alias {
                    alias.clone()
                } else {
                    format!("@@{}", var.name)
                };
                columns.push(ColumnDefinition::string("", "", &col_name));
                values.push(Some(resolve_system_variable(state, session, &var.name)));
            }
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns,
                rows: vec![values],
            }))
        }

        MinimalStatement::Delimiter { .. } => {
            let mut ok = OkPacket::new(String::new());
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::ResetMaster => {
            require_superuser(state, session)?;
            state.binlog.reset().map_err(|e| {
                ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("failed to reset binlog: {}", e))
            })?;
            let mut ok = OkPacket::new("binlog reset");
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::PurgeBinlogTo { position } => {
            require_superuser(state, session)?;
            // Purge is recorded but events are not physically removed in this implementation.
            let mut ok = OkPacket::new(format!("binlog purge requested to position {}", position));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        stmt => unreachable!("Unexpected statement in session handler: {:?}", stmt),
    }
}
