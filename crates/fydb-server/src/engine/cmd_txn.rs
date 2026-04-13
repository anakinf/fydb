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
        MinimalStatement::Begin => {
            state.begin_transaction_with_isolation(session.session_id, session.isolation_level)?;
            session.begin_transaction();
            let mut ok = OkPacket::new("transaction started");
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::Commit => {
            if let Err(error) = state.commit_transaction(session.session_id) {
                if error.sql_state == SQLSTATE_SERIALIZATION_FAILURE {
                    session.finish_transaction();
                }
                return Err(error);
            }
            session.finish_transaction();
            let mut ok = OkPacket::new("transaction committed");
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::Savepoint { name } => {
            validate_savepoint_name(&name)?;
            state.create_savepoint(session.session_id, &name)?;
            let mut ok = OkPacket::new(format!("savepoint '{}' created", name));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::RollbackToSavepoint { name } => {
            validate_savepoint_name(&name)?;
            state.rollback_to_savepoint(session.session_id, &name)?;
            let mut ok = OkPacket::new(format!("rolled back to savepoint '{}'", name));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::Rollback => {
            state.rollback_transaction(session.session_id)?;
            session.finish_transaction();
            let mut ok = OkPacket::new("transaction rolled back");
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::ReleaseSavepoint { name } => {
            validate_savepoint_name(&name)?;
            state.release_savepoint(session.session_id, &name)?;
            let mut ok = OkPacket::new(format!("savepoint '{}' released", name));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::Checkpoint => {
            if session.in_transaction {
                return Err(ProtocolError::new(
                    1192,
                    SQLSTATE_TRANSACTION_STATE,
                    "cannot run CHECKPOINT inside an active transaction",
                ));
            }
            require_superuser(state, session)?;
            let transaction_id = state.checkpoint_catalog()?;
            let mut ok = OkPacket::new(format!(
                "checkpoint completed at transaction {}",
                transaction_id
            ));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::BackupTo { path } => {
            if session.in_transaction {
                return Err(ProtocolError::new(
                    1192,
                    SQLSTATE_TRANSACTION_STATE,
                    "cannot run BACKUP inside an active transaction",
                ));
            }
            require_superuser(state, session)?;
            let resolved_path = state.resolve_backup_path(&path)?;
            let transaction_id = state.backup_to_path(resolved_path.clone())?;
            let mut ok = OkPacket::new(format!(
                "backup completed at transaction {} to '{}'",
                transaction_id,
                resolved_path.display(),
            ));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::InspectBackup { path } => {
            require_superuser(state, session)?;
            let resolved_path = state.resolve_backup_path(&path)?;
            Ok(ExecutionOutcome::Resultset(inspect_backup_resultset(&resolved_path)?))
        }

        MinimalStatement::RestoreFrom { path } => {
            if session.in_transaction {
                return Err(ProtocolError::new(
                    1192,
                    SQLSTATE_TRANSACTION_STATE,
                    "cannot run RESTORE inside an active transaction",
                ));
            }
            require_superuser(state, session)?;
            let resolved_path = state.resolve_backup_path(&path)?;
            let transaction_id = state.restore_from_path(session.session_id, resolved_path.clone())?;
            let mut ok = OkPacket::new(format!(
                "restore completed at transaction {} from '{}'",
                transaction_id,
                resolved_path.display(),
            ));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::SetSessionIsolationLevel { level } => {
            if session.in_transaction {
                return Err(ProtocolError::new(
                    1568,
                    SQLSTATE_ACTIVE_SQL_TRANSACTION,
                    "transaction characteristics can't be changed while a transaction is in progress",
                ));
            }
            session.set_isolation_level(map_isolation_level(level));
            let mut ok = OkPacket::new(format!(
                "session isolation level set to {}",
                session.isolation_level.as_mysql_name()
            ));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        stmt => unreachable!("Unexpected statement in txn handler: {:?}", stmt),
    }
}
