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
        MinimalStatement::CreateProcedure { name, or_replace, params, body }
        | MinimalStatement::CreateFunction { name, or_replace, params, body, .. } => {
            let (is_function, returns) = match &parse_minimal(sql) {
                MinimalStatement::CreateFunction { returns, .. } => (true, returns.clone()),
                _ => (false, String::new()),
            };
            let (schema, proc_name) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            let definer = session
                .authenticated_user
                .clone()
                .unwrap_or_else(|| "root@localhost".to_string());
            let proc = ProcedureCatalog {
                name: proc_name.clone(),
                params: params.clone(),
                body: body.clone(),
                definer: definer.clone(),
                is_function,
                returns: returns.clone(),
            };
            state.apply_catalog_change(
                session,
                vec![Mutation::CreateProcedure {
                    database: schema.clone(),
                    name: proc_name.clone(),
                    params: params.clone(),
                    body: body.clone(),
                    definer,
                    is_function,
                    returns,
                    or_replace,
                }],
                move |catalog, _| {
                    catalog.create_procedure(&schema, proc, or_replace).map_err(map_catalog_error)
                },
            )?;
            let mut ok = OkPacket::new(format!(
                "{} '{}' created",
                if is_function { "function" } else { "procedure" },
                proc_name
            ));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::DropProcedure { name, if_exists }
        | MinimalStatement::DropFunction { name, if_exists } => {
            let is_function = matches!(parse_minimal(sql), MinimalStatement::DropFunction { .. });
            let (schema, proc_name) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            state.apply_catalog_change(
                session,
                vec![Mutation::DropProcedure {
                    database: schema.clone(),
                    name: proc_name.clone(),
                    if_exists,
                    is_function,
                }],
                move |catalog, _| {
                    catalog.drop_procedure(&schema, &proc_name, if_exists).map_err(map_catalog_error)
                },
            )?;
            let mut ok = OkPacket::new(format!(
                "{} dropped",
                if is_function { "function" } else { "procedure" }
            ));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::CallProcedure { name, args: _ } => {
            let (schema, proc_name) = resolve_object_name(session, &name)?;
            let proc_body = state.read_catalog(session, |catalog| {
                catalog.get_procedure(&schema, &proc_name).map(|p| p.body.clone()).map_err(map_catalog_error)
            })?;
            // Execute each statement in the body sequentially.
            // Body is the raw SQL between BEGIN...END (exclusive) or a single statement.
            let body_inner = {
                let upper = proc_body.trim().to_ascii_uppercase();
                if upper.starts_with("BEGIN") && upper.ends_with("END") {
                    proc_body.trim()[5..proc_body.trim().len() - 3].trim().to_string()
                } else {
                    proc_body.trim().to_string()
                }
            };
            let mut last = ExecutionOutcome::Ok(OkPacket::new(String::new()));
            for stmt in body_inner.split(';') {
                let stmt = stmt.trim();
                if stmt.is_empty() {
                    continue;
                }
                last = execute_query(state, session, stmt)?;
            }
            Ok(last)
        }

        MinimalStatement::CreateTrigger { name, timing, event, table, body } => {
            let (schema, table_name) = resolve_object_name(session, &table)?;
            ensure_writable_schema(&schema)?;
            let definer = session
                .authenticated_user
                .clone()
                .unwrap_or_else(|| "root@localhost".to_string());
            let timing_upper = timing.to_ascii_uppercase();
            let event_upper = event.to_ascii_uppercase();
            let trigger = TriggerCatalog {
                name: name.clone(),
                timing: timing_upper.clone(),
                event: event_upper.clone(),
                table_name: table_name.clone(),
                body: body.clone(),
                definer: definer.clone(),
            };
            state.apply_catalog_change(
                session,
                vec![Mutation::CreateTrigger {
                    database: schema.clone(),
                    name: name.clone(),
                    timing: timing_upper,
                    event: event_upper,
                    table_name,
                    body: body.clone(),
                    definer,
                }],
                move |catalog, _| {
                    catalog.create_trigger(&schema, trigger, false).map_err(map_catalog_error)
                },
            )?;
            let mut ok = OkPacket::new(format!("trigger '{}' created", name));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::DropTrigger { name, table, if_exists } => {
            // Determine schema from table qualifier or current schema
            let schema = if let Some(t) = &table {
                if let Some(s) = &t.schema { s.clone() } else { require_current_schema(session)? }
            } else {
                require_current_schema(session)?
            };
            ensure_writable_schema(&schema)?;
            state.apply_catalog_change(
                session,
                vec![Mutation::DropTrigger {
                    database: schema.clone(),
                    name: name.clone(),
                    if_exists,
                }],
                move |catalog, _| {
                    catalog.drop_trigger(&schema, &name, if_exists).map_err(map_catalog_error)
                },
            )?;
            let mut ok = OkPacket::new("trigger dropped".to_string());
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::CreateEvent { name, if_not_exists, schedule, body } => {
            let (schema, ev_name) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            let definer = session
                .authenticated_user
                .clone()
                .unwrap_or_else(|| "root@localhost".to_string());
            let ev = EventCatalog {
                name: ev_name.clone(),
                schedule: schedule.clone(),
                body: body.clone(),
                definer: definer.clone(),
                enabled: true,
            };
            state.apply_catalog_change(
                session,
                vec![Mutation::CreateEvent {
                    database: schema.clone(),
                    name: ev_name.clone(),
                    schedule: schedule.clone(),
                    body: body.clone(),
                    definer,
                    enabled: true,
                    if_not_exists,
                }],
                move |catalog, _| {
                    catalog.create_event(&schema, ev, if_not_exists).map_err(map_catalog_error)
                },
            )?;
            let mut ok = OkPacket::new(format!("event '{}' created", ev_name));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::DropEvent { name, if_exists } => {
            let (schema, ev_name) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            state.apply_catalog_change(
                session,
                vec![Mutation::DropEvent {
                    database: schema.clone(),
                    name: ev_name.clone(),
                    if_exists,
                }],
                move |catalog, _| {
                    catalog.drop_event(&schema, &ev_name, if_exists).map_err(map_catalog_error)
                },
            )?;
            let mut ok = OkPacket::new("event dropped".to_string());
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::AlterEvent { name, enabled } => {
            let (schema, ev_name) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            state.apply_catalog_change(
                session,
                vec![],
                move |catalog, _| {
                    catalog.alter_event_enabled(&schema, &ev_name, enabled).map_err(map_catalog_error)
                },
            )?;
            let mut ok = OkPacket::new("event altered".to_string());
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        stmt => unreachable!("Unexpected statement in stored handler: {:?}", stmt),
    }
}
