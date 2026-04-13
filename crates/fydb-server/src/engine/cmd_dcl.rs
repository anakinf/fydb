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
        MinimalStatement::UseDatabase { name } => {
            let name_lower = name.to_ascii_lowercase();
            let exists = state.read_catalog(session, |catalog| Ok(catalog.database_exists(&name_lower)))?;
            if !exists {
                return Err(ProtocolError::new(
                    1049,
                    SQLSTATE_UNKNOWN_DATABASE,
                    format!("Unknown database '{}'", name),
                ));
            }

            session.set_schema(name_lower.clone());
            let mut ok = OkPacket::new(format!("schema changed to '{}'", name));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::Grant {
            privilege,
            database,
            table,
            username,
        } => {
            require_superuser(state, session)?;
            let mut priv_set = BTreeSet::new();
            for part in privilege.split(',') {
                let token = part.trim();
                if token.is_empty() {
                    continue;
                }
                let priv_value = parse_privilege_name(token)?;
                if priv_value == Privilege::All {
                    for p in Privilege::all_dml_privileges() {
                        priv_set.insert(p);
                    }
                } else {
                    priv_set.insert(priv_value);
                }
            }
            if priv_set.is_empty() {
                return Err(ProtocolError::new(
                    1221,
                    SQLSTATE_GENERAL_ERROR,
                    format!("unknown privilege type '{}'", privilege),
                ));
            }
            let privs = priv_set.into_iter().collect::<Vec<_>>();
            for p in &privs {
                state.apply_catalog_change(
                    session,
                    vec![Mutation::GrantPrivilege {
                        username: username.clone(),
                        privilege: *p,
                        database: database.clone(),
                        table: table.clone(),
                    }],
                    |catalog, _| {
                        catalog
                            .grant_privilege(&username, *p, database.clone(), table.clone())
                            .map_err(map_catalog_error)
                    },
                )?;
            }
            let scope = format_privilege_scope(database.as_deref(), table.as_deref());
            let mut ok = OkPacket::new(format!(
                "granted {} on {} to '{}'",
                privilege, scope, username
            ));
            ok.affected_rows = privs.len() as u64;
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::Revoke {
            privilege,
            database,
            table,
            username,
        } => {
            require_superuser(state, session)?;
            let mut priv_set = BTreeSet::new();
            for part in privilege.split(',') {
                let token = part.trim();
                if token.is_empty() {
                    continue;
                }
                let priv_value = parse_privilege_name(token)?;
                if priv_value == Privilege::All {
                    for p in Privilege::all_dml_privileges() {
                        priv_set.insert(p);
                    }
                } else {
                    priv_set.insert(priv_value);
                }
            }
            if priv_set.is_empty() {
                return Err(ProtocolError::new(
                    1221,
                    SQLSTATE_GENERAL_ERROR,
                    format!("unknown privilege type '{}'", privilege),
                ));
            }
            let privs = priv_set.into_iter().collect::<Vec<_>>();
            for p in &privs {
                state.apply_catalog_change(
                    session,
                    vec![Mutation::RevokePrivilege {
                        username: username.clone(),
                        privilege: *p,
                        database: database.clone(),
                        table: table.clone(),
                    }],
                    |catalog, _| {
                        catalog
                            .revoke_privilege(&username, *p, database.clone(), table.clone())
                            .map_err(map_catalog_error)
                    },
                )?;
            }
            let scope = format_privilege_scope(database.as_deref(), table.as_deref());
            let mut ok = OkPacket::new(format!(
                "revoked {} on {} from '{}'",
                privilege, scope, username
            ));
            ok.affected_rows = privs.len() as u64;
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        stmt => unreachable!("Unexpected statement in dcl handler: {:?}", stmt),
    }
}
