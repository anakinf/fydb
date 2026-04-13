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
        MinimalStatement::ShowDatabases { like } => {
            let rows = state
                .read_catalog(session, |catalog| Ok(catalog.list_databases_owned()))?
                .into_iter()
                .filter(|name| like.as_ref().is_none_or(|pattern| text_like_matches(name, pattern)))
                .map(|name| vec![Some(name)])
                .collect();

            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![ColumnDefinition::string("", "", "Database")],
                rows,
            }))
        }

        MinimalStatement::ShowTableStatus { database, like } => {
            let schema = database.unwrap_or_else(|| {
                session
                    .current_schema
                    .clone()
                    .unwrap_or_else(|| "default".to_string())
            });
            let resultset =
                filter_resultset_first_column_like(show_table_status(state, session, &schema)?, like.as_deref());
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::ShowTables { database, like } => {
            let schema = if let Some(database) = database {
                database
            } else {
                require_current_schema(session)?
            };
            let table_rows: Vec<(String, String)> = if is_system_schema(&schema) {
                system_schema_table_names(&schema)
                    .into_iter()
                    .map(|name| (name, "SYSTEM VIEW".to_string()))
                    .collect()
            } else {
                state.read_catalog(session, |catalog| {
                    let mut rows: Vec<(String, String)> = catalog
                        .list_tables_owned(&schema)
                        .map_err(map_catalog_error)?
                        .into_iter()
                        .map(|name| (name, "BASE TABLE".to_string()))
                        .collect();
                    rows.extend(
                        catalog
                            .list_views(&schema)
                            .into_iter()
                            .map(|(name, _)| (name, "VIEW".to_string())),
                    );
                    Ok(rows)
                })?
            };
            let rows = table_rows
                .into_iter()
                .filter(|(name, _)| like.as_ref().is_none_or(|pattern| text_like_matches(name, pattern)))
                .map(|(name, _)| vec![Some(name)])
                .collect();

            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![ColumnDefinition::string("", "", format!("Tables_in_{schema}"))],
                rows,
            }))
        }

        MinimalStatement::ShowUsers { like } => {
            require_superuser(state, session)?;
            let rows = state
                .read_catalog(session, |catalog| Ok(catalog.list_users_owned()))?
                .into_iter()
                .filter(|user| like.as_ref().is_none_or(|pattern| text_like_matches(&user.username, pattern)))
                .map(|user| {
                    vec![
                        Some(user.username),
                        Some(if user.superuser { "YES" } else { "NO" }.to_string()),
                    ]
                })
                .collect();

            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![
                    ColumnDefinition::string("", "", "User"),
                    ColumnDefinition::string("", "", "Superuser"),
                ],
                rows,
            }))
        }

        MinimalStatement::ShowGrants { username } => {
            let target_user = resolve_target_username(state, session, username.as_deref())?;
            let resultset = show_grants_resultset(state, session, &target_user)?;
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::ShowCreateUser { username } => {
            let resultset = show_create_user_resultset(state, session, &username)?;
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::ShowHealth => Ok(ExecutionOutcome::Resultset(show_health_resultset(state))),

        MinimalStatement::ShowLocks => Ok(ExecutionOutcome::Resultset(show_locks_resultset(
            state.list_visible_locks(session)?,
        ))),

        MinimalStatement::ShowTransactions => Ok(ExecutionOutcome::Resultset(
            show_transactions_resultset(state.list_visible_transactions(session)?),
        )),

        MinimalStatement::ShowProcesslist => Ok(ExecutionOutcome::Resultset(show_processlist_resultset(
            state.list_visible_sessions(session)?,
        ))),

        MinimalStatement::ShowStatus { like } => Ok(ExecutionOutcome::Resultset(
            filter_resultset_first_column_like(
                show_name_value_resultset("", "", "Variable_name", "Value", status_rows(state)),
                like.as_deref(),
            ),
        )),

        MinimalStatement::ShowVariables { like } => Ok(ExecutionOutcome::Resultset(
            filter_resultset_first_column_like(
                show_name_value_resultset(
                "",
                "",
                "Variable_name",
                "Value",
                variable_rows(state, session),
                ),
                like.as_deref(),
            ),
        )),

        MinimalStatement::ShowEngines => Ok(ExecutionOutcome::Resultset(show_engines_resultset())),

        MinimalStatement::ShowColumns { name, like } => {
            let resultset = describe_object(state, session, &name)?;
            let resultset = filter_resultset_first_column_like(resultset, like.as_deref());
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::DescribeTable { name, like } => {
            let resultset = describe_object(state, session, &name)?;
            let resultset = filter_resultset_first_column_like(resultset, like.as_deref());
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::ShowCreateDatabase { name } => {
            let resultset = show_create_database(state, session, &name)?;
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::ShowCreateTable { name } => {
            let resultset = show_create_table(state, session, &name)?;
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::ShowIndexes { name } => {
            let resultset = show_indexes(state, session, &name)?;
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::CheckTable { name } => {
            let resultset = table_maintenance_resultset(state, session, &name, "check", false)?;
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::AnalyzeTable { name } => {
            let resultset = table_maintenance_resultset(state, session, &name, "analyze", false)?;
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::OptimizeTable { name } => {
            let resultset = table_maintenance_resultset(state, session, &name, "optimize", true)?;
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::ShowEngineStatus => {
            Ok(ExecutionOutcome::Resultset(show_engine_status_resultset(state)))
        }

        MinimalStatement::ShowWarnings => {
            let warnings = session.take_warnings();
            let rows: Vec<Vec<Option<String>>> = warnings
                .into_iter()
                .map(|(level, code, message)| {
                    vec![Some(level), Some(code.to_string()), Some(message)]
                })
                .collect();
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![
                    ColumnDefinition::string("", "", "Level"),
                    ColumnDefinition::int64("", "", "Code"),
                    ColumnDefinition::string("", "", "Message"),
                ],
                rows,
            }))
        }

        MinimalStatement::ShowCollation { like } => {
            Ok(ExecutionOutcome::Resultset(show_collation_resultset(like.as_deref())))
        }

        MinimalStatement::ShowCharacterSet { like } => {
            Ok(ExecutionOutcome::Resultset(show_character_set_resultset(like.as_deref())))
        }

        MinimalStatement::ShowFullTables { database, like, where_table_type } => {
            let schema = if let Some(database) = database {
                database
            } else {
                require_current_schema(session)?
            };
            let table_rows: Vec<(String, String)> = if is_system_schema(&schema) {
                system_schema_table_names(&schema)
                    .into_iter()
                    .map(|name| (name, "SYSTEM VIEW".to_string()))
                    .collect()
            } else {
                state.read_catalog(session, |catalog| {
                    let mut rows: Vec<(String, String)> = catalog
                        .list_tables_owned(&schema)
                        .map_err(map_catalog_error)?
                        .into_iter()
                        .map(|name| (name, "BASE TABLE".to_string()))
                        .collect();
                    rows.extend(
                        catalog
                            .list_views(&schema)
                            .into_iter()
                            .map(|(name, _)| (name, "VIEW".to_string())),
                    );
                    Ok(rows)
                })?
            };
            let rows = table_rows
                .into_iter()
                .filter(|(name, _)| like.as_ref().is_none_or(|pattern| text_like_matches(name, pattern)))
                .filter(|(_, table_type)| {
                    if let Some((eq, val)) = &where_table_type {
                        let matches = table_type.to_uppercase() == *val;
                        if *eq { matches } else { !matches }
                    } else {
                        true
                    }
                })
                .map(|(name, table_type)| vec![Some(name), Some(table_type)])
                .collect();

            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![
                    ColumnDefinition::string("", "", format!("Tables_in_{schema}")),
                    ColumnDefinition::string("", "", "Table_type"),
                ],
                rows,
            }))
        }

        MinimalStatement::ShowFullColumns { name, like } => {
            let (schema, table_name) = resolve_object_name(session, &name)?;
            let resultset = show_full_columns(state, session, &schema, &table_name, like.as_deref())?;
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::ShowProcedureStatus { like } | MinimalStatement::ShowFunctionStatus { like } => {
            let is_function = matches!(parse_minimal(sql), MinimalStatement::ShowFunctionStatus { .. });
            let type_label = if is_function { "FUNCTION" } else { "PROCEDURE" };
            let cols = vec![
                ColumnDefinition::string("", "", "Db"),
                ColumnDefinition::string("", "", "Name"),
                ColumnDefinition::string("", "", "Type"),
                ColumnDefinition::string("", "", "Definer"),
                ColumnDefinition::string("", "", "Modified"),
                ColumnDefinition::string("", "", "Created"),
                ColumnDefinition::string("", "", "Security_type"),
                ColumnDefinition::string("", "", "Comment"),
                ColumnDefinition::string("", "", "character_set_client"),
                ColumnDefinition::string("", "", "collation_connection"),
                ColumnDefinition::string("", "", "Database Collation"),
            ];
            let db_names = state.read_catalog(session, |catalog| Ok(catalog.list_databases_owned()))?;
            let mut rows: Vec<Vec<Option<String>>> = Vec::new();
            for db_name in &db_names {
                let procs = state.read_catalog(session, |catalog| {
                    catalog.list_procedures(db_name)
                        .map(|v| v.into_iter().cloned().collect::<Vec<_>>())
                        .map_err(map_catalog_error)
                })?;
                for proc in procs {
                    if proc.is_function != is_function {
                        continue;
                    }
                    if let Some(pat) = &like {
                        if !text_like_matches(&proc.name, pat) {
                            continue;
                        }
                    }
                    rows.push(vec![
                        Some(db_name.clone()),
                        Some(proc.name.clone()),
                        Some(type_label.to_string()),
                        Some(proc.definer.clone()),
                        None,
                        None,
                        Some("DEFINER".to_string()),
                        Some(String::new()),
                        Some("utf8mb4".to_string()),
                        Some("utf8mb4_general_ci".to_string()),
                        Some("utf8mb4_general_ci".to_string()),
                    ]);
                }
            }
            Ok(ExecutionOutcome::Resultset(TextResultset { columns: cols, rows }))
        }

        MinimalStatement::ShowCreateProcedure { name } => {
            let (schema, proc_name) = resolve_object_name(session, &name)?;
            let proc = state.read_catalog(session, |catalog| {
                catalog.get_procedure(&schema, &proc_name).map(|p| p.clone()).map_err(map_catalog_error)
            })?;
            if proc.is_function {
                return Err(ProtocolError::new(
                    1305,
                    SQLSTATE_GENERAL_ERROR,
                    format!("PROCEDURE '{}' does not exist", proc_name),
                ));
            }
            let create_sql = format!(
                "CREATE PROCEDURE `{}`({}) {}",
                proc.name,
                proc.params,
                proc.body
            );
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![
                    ColumnDefinition::string("", "", "Procedure"),
                    ColumnDefinition::string("", "", "sql_mode"),
                    ColumnDefinition::string("", "", "Create Procedure"),
                    ColumnDefinition::string("", "", "character_set_client"),
                    ColumnDefinition::string("", "", "collation_connection"),
                    ColumnDefinition::string("", "", "Database Collation"),
                ],
                rows: vec![vec![
                    Some(proc.name.clone()),
                    Some(String::new()),
                    Some(create_sql),
                    Some("utf8mb4".to_string()),
                    Some("utf8mb4_general_ci".to_string()),
                    Some("utf8mb4_general_ci".to_string()),
                ]],
            }))
        }

        MinimalStatement::ShowCreateFunction { name } => {
            let (schema, function_name) = resolve_object_name(session, &name)?;
            let routine = state.read_catalog(session, |catalog| {
                catalog.get_procedure(&schema, &function_name).map(|p| p.clone()).map_err(map_catalog_error)
            })?;
            if !routine.is_function {
                return Err(ProtocolError::new(
                    1305,
                    SQLSTATE_GENERAL_ERROR,
                    format!("FUNCTION '{}' does not exist", function_name),
                ));
            }
            let returns = routine.returns.trim();
            let returns_clause = if returns.is_empty() {
                String::new()
            } else {
                format!(" RETURNS {}", returns)
            };
            let create_sql = format!(
                "CREATE FUNCTION `{}`({}){} {}",
                routine.name,
                routine.params,
                returns_clause,
                routine.body
            );
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![
                    ColumnDefinition::string("", "", "Function"),
                    ColumnDefinition::string("", "", "sql_mode"),
                    ColumnDefinition::string("", "", "Create Function"),
                    ColumnDefinition::string("", "", "character_set_client"),
                    ColumnDefinition::string("", "", "collation_connection"),
                    ColumnDefinition::string("", "", "Database Collation"),
                ],
                rows: vec![vec![
                    Some(routine.name.clone()),
                    Some(String::new()),
                    Some(create_sql),
                    Some("utf8mb4".to_string()),
                    Some("utf8mb4_general_ci".to_string()),
                    Some("utf8mb4_general_ci".to_string()),
                ]],
            }))
        }

        MinimalStatement::ShowTriggers { database, like } => {
            let db_name = if let Some(db) = database {
                db
            } else {
                require_current_schema(session)?
            };
            let triggers = state.read_catalog(session, |catalog| {
                catalog.list_triggers(&db_name)
                    .map(|v| v.into_iter().cloned().collect::<Vec<_>>())
                    .map_err(map_catalog_error)
            })?;
            let rows: Vec<Vec<Option<String>>> = triggers
                .into_iter()
                .filter(|t| like.as_ref().is_none_or(|p| text_like_matches(&t.name, p)))
                .map(|t| vec![
                    Some(t.name.clone()),
                    Some(t.event.clone()),
                    Some(t.table_name.clone()),
                    Some(t.body.clone()),
                    Some(t.timing.clone()),
                    Some(t.definer.clone()),
                    Some(db_name.clone()),
                    Some("utf8mb4".to_string()),
                    Some("utf8mb4_general_ci".to_string()),
                    Some("utf8mb4_general_ci".to_string()),
                ])
                .collect();
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![
                    ColumnDefinition::string("", "", "Trigger"),
                    ColumnDefinition::string("", "", "Event"),
                    ColumnDefinition::string("", "", "Table"),
                    ColumnDefinition::string("", "", "Statement"),
                    ColumnDefinition::string("", "", "Timing"),
                    ColumnDefinition::string("", "", "Definer"),
                    ColumnDefinition::string("", "", "sql_mode"),
                    ColumnDefinition::string("", "", "character_set_client"),
                    ColumnDefinition::string("", "", "collation_connection"),
                    ColumnDefinition::string("", "", "Database Collation"),
                ],
                rows,
            }))
        }

        MinimalStatement::ShowCreateTrigger { name } => {
            let schema = require_current_schema(session)?;
            let trigger = state.read_catalog(session, |catalog| {
                catalog.list_triggers(&schema)
                    .map_err(map_catalog_error)
                    .map(|triggers| {
                        triggers.into_iter().find(|t| t.name.eq_ignore_ascii_case(&name)).cloned()
                    })
            })?;
            match trigger {
                None => Err(ProtocolError::new(1360, SQLSTATE_GENERAL_ERROR,
                    format!("Trigger '{}' does not exist", name))),
                Some(t) => {
                    let create_sql = format!(
                        "CREATE TRIGGER `{}` {} {} ON `{}` FOR EACH ROW {}",
                        t.name, t.timing, t.event, t.table_name, t.body
                    );
                    Ok(ExecutionOutcome::Resultset(TextResultset {
                        columns: vec![
                            ColumnDefinition::string("", "", "Trigger"),
                            ColumnDefinition::string("", "", "sql_mode"),
                            ColumnDefinition::string("", "", "SQL Original Statement"),
                            ColumnDefinition::string("", "", "character_set_client"),
                            ColumnDefinition::string("", "", "collation_connection"),
                            ColumnDefinition::string("", "", "Database Collation"),
                        ],
                        rows: vec![vec![
                            Some(t.name.clone()),
                            Some(String::new()),
                            Some(create_sql),
                            Some("utf8mb4".to_string()),
                            Some("utf8mb4_general_ci".to_string()),
                            Some("utf8mb4_general_ci".to_string()),
                        ]],
                    }))
                }
            }
        }

        MinimalStatement::ShowEvents { database, like } => {
            let db_name = if let Some(db) = database {
                db
            } else {
                require_current_schema(session)?
            };
            let events = state.read_catalog(session, |catalog| {
                catalog.list_events(&db_name)
                    .map(|v| v.into_iter().cloned().collect::<Vec<_>>())
                    .map_err(map_catalog_error)
            })?;
            let rows: Vec<Vec<Option<String>>> = events
                .into_iter()
                .filter(|e| like.as_ref().is_none_or(|p| text_like_matches(&e.name, p)))
                .map(|e| vec![
                    Some(db_name.clone()),
                    Some(e.name.clone()),
                    Some(e.definer.clone()),
                    Some("SYSTEM".to_string()),
                    Some("RECURRING".to_string()),
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(if e.enabled { "ENABLED" } else { "DISABLED" }.to_string()),
                    Some("0".to_string()),
                    Some("utf8mb4".to_string()),
                    Some("utf8mb4_general_ci".to_string()),
                    Some("utf8mb4_general_ci".to_string()),
                ])
                .collect();
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![
                    ColumnDefinition::string("", "", "Db"),
                    ColumnDefinition::string("", "", "Name"),
                    ColumnDefinition::string("", "", "Definer"),
                    ColumnDefinition::string("", "", "Time zone"),
                    ColumnDefinition::string("", "", "Type"),
                    ColumnDefinition::string("", "", "Execute at"),
                    ColumnDefinition::string("", "", "Interval value"),
                    ColumnDefinition::string("", "", "Interval field"),
                    ColumnDefinition::string("", "", "Starts"),
                    ColumnDefinition::string("", "", "Ends"),
                    ColumnDefinition::string("", "", "Status"),
                    ColumnDefinition::string("", "", "Originator"),
                    ColumnDefinition::string("", "", "character_set_client"),
                    ColumnDefinition::string("", "", "collation_connection"),
                    ColumnDefinition::string("", "", "Database Collation"),
                ],
                rows,
            }))
        }

        MinimalStatement::ShowMasterStatus => {
            require_superuser(state, session)?;
            let file = state.binlog.file_name();
            let position = state.binlog.position();
            let uuid = state.binlog.server_uuid().to_string();
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![
                    ColumnDefinition::string("", "", "File"),
                    ColumnDefinition::int64("", "", "Position"),
                    ColumnDefinition::string("", "", "Binlog_Do_DB"),
                    ColumnDefinition::string("", "", "Binlog_Ignore_DB"),
                    ColumnDefinition::string("", "", "Executed_Gtid_Set"),
                ],
                rows: vec![vec![
                    Some(file),
                    Some(position.to_string()),
                    Some(String::new()),
                    Some(String::new()),
                    Some(uuid),
                ]],
            }))
        }

        MinimalStatement::ShowBinlogEvents { limit } => {
            require_superuser(state, session)?;
            let events = state.binlog.read_events().unwrap_or_default();
            let rows: Vec<_> = events
                .into_iter()
                .take(limit.unwrap_or(1000))
                .map(|e| {
                    vec![
                        Some(e.gtid.clone()),
                        Some(e.position.to_string()),
                        Some(e.transaction_id.to_string()),
                        Some(e.statement.clone()),
                        Some(e.timestamp.to_string()),
                    ]
                })
                .collect();
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![
                    ColumnDefinition::string("", "", "Gtid"),
                    ColumnDefinition::int64("", "", "Position"),
                    ColumnDefinition::int64("", "", "Transaction_Id"),
                    ColumnDefinition::string("", "", "Statement"),
                    ColumnDefinition::int64("", "", "Timestamp"),
                ],
                rows,
            }))
        }

        MinimalStatement::ShowMetrics { like } => {
            let map = state.metrics.as_map();
            let rows: Vec<_> = map
                .into_iter()
                .filter(|(key, _)| {
                    like.as_ref().is_none_or(|pattern| text_like_matches(key, pattern))
                })
                .map(|(key, val)| vec![Some(key), Some(val)])
                .collect();
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![
                    ColumnDefinition::string("", "", "Metric"),
                    ColumnDefinition::string("", "", "Value"),
                ],
                rows,
            }))
        }

        MinimalStatement::ShowAuditLog { limit } => {
            require_superuser(state, session)?;
            let entries = state.audit_log.recent(limit.unwrap_or(100));
            let rows: Vec<_> = entries
                .into_iter()
                .map(|e| {
                    vec![
                        Some(e.timestamp.to_string()),
                        Some(e.session_id.to_string()),
                        Some(e.user.clone()),
                        Some(e.host.clone()),
                        Some(format!("{:?}", e.action)),
                        Some(if e.success { "OK" } else { "FAIL" }.to_string()),
                        Some(e.detail.clone()),
                    ]
                })
                .collect();
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![
                    ColumnDefinition::string("", "", "Timestamp"),
                    ColumnDefinition::int64("", "", "Session_Id"),
                    ColumnDefinition::string("", "", "User"),
                    ColumnDefinition::string("", "", "Host"),
                    ColumnDefinition::string("", "", "Action"),
                    ColumnDefinition::string("", "", "Status"),
                    ColumnDefinition::string("", "", "Detail"),
                ],
                rows,
            }))
        }

        MinimalStatement::ShowCreateView { name } => {
            let (schema, view_name) = resolve_object_name(session, &name)?;
            let body = state.read_catalog(session, |catalog| {
                catalog.get_view(&schema, &view_name)
                    .ok_or_else(|| ProtocolError::new(1051, SQLSTATE_TABLE_NOT_FOUND,
                        format!("Unknown view '{}'", view_name)))
                    .map(|s| s.to_string())
            })?;
            Ok(ExecutionOutcome::Resultset(TextResultset {
                columns: vec![
                    ColumnDefinition::string("", "", "View"),
                    ColumnDefinition::string("", "", "Create View"),
                ],
                rows: vec![vec![
                    Some(view_name),
                    Some(format!("CREATE VIEW `{}` AS {}", name.name, body)),
                ]],
            }))
        }

        stmt => unreachable!("Unexpected statement in show handler: {:?}", stmt),
    }
}
