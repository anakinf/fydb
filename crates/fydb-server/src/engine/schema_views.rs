#[allow(unused_imports)]
use std::{
    cmp::Ordering as CmpOrdering,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
#[allow(unused_imports)]
use anyhow::{Context, anyhow};
#[allow(unused_imports)]
use fydb_protocol::{ColumnDefinition, OkPacket, StatusFlags, TextResultset, column_type, column_flags};
#[allow(unused_imports)]
use fydb_session::{ConnectionPhase, IsolationLevel, SessionState};
#[allow(unused_imports)]
use fydb_sql::{
    AlterTableAction, Assignment, IsolationLevelSpec, MinimalStatement, ObjectName, OrderBy,
    Predicate, PredicateOperator as SqlPredicateOperator, SelectAggregate, SelectAggregateItem,
    SelectJoin, SelectJoinType, SelectProjection, SetScope, parse_minimal,
};
#[allow(unused_imports)]
use fydb_storage::{
    AccessPath, Catalog, CatalogError, ColumnCatalog, IndexCatalog, Privilege, TableCatalog,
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
use super::{
    ServerState, ExecutionOutcome, SystemView, LiveSession, VisibleTransaction, VisibleLock,
    LockMode, LockRequest, ResourceLock,
    SQLSTATE_NOT_SUPPORTED, SQLSTATE_GENERAL_ERROR, SQLSTATE_UNKNOWN_DATABASE,
    SQLSTATE_NO_DATABASE, SQLSTATE_TABLE_EXISTS, SQLSTATE_TABLE_NOT_FOUND,
    SQLSTATE_GROUP_BY_ERROR, SQLSTATE_COLUMN_COUNT_MISMATCH, SQLSTATE_UNKNOWN_COLUMN,
    SQLSTATE_INTEGRITY_CONSTRAINT_VIOLATION, SQLSTATE_NUMERIC_VALUE_OUT_OF_RANGE,
    SQLSTATE_TRANSACTION_STATE, SQLSTATE_SERIALIZATION_FAILURE, SQLSTATE_INSUFFICIENT_PRIVILEGE,
    SQLSTATE_SAVEPOINT_ERROR, SQLSTATE_LOCK_WAIT_TIMEOUT, 
    SQLSTATE_ACTIVE_SQL_TRANSACTION,
    INFORMATION_SCHEMA_NAME, PERFORMANCE_SCHEMA_NAME, MYSQL_SCHEMA_NAME,
    INFORMATION_SCHEMA_TABLES_VIEW, INFORMATION_SCHEMA_SCHEMATA_VIEW,
    INFORMATION_SCHEMA_COLUMNS_VIEW, INFORMATION_SCHEMA_STATISTICS_VIEW,
    INFORMATION_SCHEMA_TRIGGERS_VIEW, INFORMATION_SCHEMA_FILES_VIEW,
    INFORMATION_SCHEMA_PARTITIONS_VIEW,
    INFORMATION_SCHEMA_ROUTINES_VIEW, INFORMATION_SCHEMA_PARAMETERS_VIEW, INFORMATION_SCHEMA_EVENTS_VIEW,
    INFORMATION_SCHEMA_VIEWS_VIEW, INFORMATION_SCHEMA_KEY_COLUMN_USAGE_VIEW,
    INFORMATION_SCHEMA_TABLE_CONSTRAINTS_VIEW, INFORMATION_SCHEMA_REFERENTIAL_CONSTRAINTS_VIEW,
    INFORMATION_SCHEMA_CHARACTER_SETS_VIEW, INFORMATION_SCHEMA_COLLATIONS_VIEW,
    INFORMATION_SCHEMA_COLLATION_CHARACTER_SET_APPLICABILITY_VIEW,
    INFORMATION_SCHEMA_ENGINES_VIEW, INFORMATION_SCHEMA_PROCESSLIST_VIEW_NAME,
    MYSQL_USER_VIEW,
    PERFORMANCE_SCHEMA_GLOBAL_STATUS_VIEW, PERFORMANCE_SCHEMA_GLOBAL_VARIABLES_VIEW,
    PERFORMANCE_SCHEMA_HEALTH_VIEW, PERFORMANCE_SCHEMA_LOCKS_VIEW,
    PERFORMANCE_SCHEMA_PROCESSLIST_VIEW, PERFORMANCE_SCHEMA_TRANSACTIONS_VIEW,
    session_status_flags,
};
use crate::catalog_store::load_catalog_checkpoint;
use super::runtime_views::{
    variable_rows, lock_rows, processlist_rows, transaction_rows, health_rows,
    show_name_value_like_resultset,
};
use super::helpers::{
    resolve_object_name, format_index_definition, statistics_rows, map_catalog_error,
    show_index_rows, show_indexes_result_columns, count_live_rows, compute_next_auto_increment,
};

pub fn is_information_schema(schema: &str) -> bool {
    schema.eq_ignore_ascii_case(INFORMATION_SCHEMA_NAME)
}

pub fn is_performance_schema(schema: &str) -> bool {
    schema.eq_ignore_ascii_case(PERFORMANCE_SCHEMA_NAME)
}

pub fn is_mysql_schema(schema: &str) -> bool {
    schema.eq_ignore_ascii_case(MYSQL_SCHEMA_NAME)
}

pub fn is_system_schema(schema: &str) -> bool {
    is_information_schema(schema) || is_performance_schema(schema) || is_mysql_schema(schema)
}

pub fn information_schema_table_names() -> Vec<String> {
    vec![
        INFORMATION_SCHEMA_CHARACTER_SETS_VIEW.to_string(),
        INFORMATION_SCHEMA_COLLATIONS_VIEW.to_string(),
        INFORMATION_SCHEMA_COLLATION_CHARACTER_SET_APPLICABILITY_VIEW.to_string(),
        INFORMATION_SCHEMA_COLUMNS_VIEW.to_string(),
        INFORMATION_SCHEMA_ENGINES_VIEW.to_string(),
        INFORMATION_SCHEMA_EVENTS_VIEW.to_string(),
        INFORMATION_SCHEMA_FILES_VIEW.to_string(),
        INFORMATION_SCHEMA_KEY_COLUMN_USAGE_VIEW.to_string(),
        INFORMATION_SCHEMA_PARTITIONS_VIEW.to_string(),
        INFORMATION_SCHEMA_PARAMETERS_VIEW.to_string(),
        INFORMATION_SCHEMA_PROCESSLIST_VIEW_NAME.to_string(),
        INFORMATION_SCHEMA_REFERENTIAL_CONSTRAINTS_VIEW.to_string(),
        INFORMATION_SCHEMA_ROUTINES_VIEW.to_string(),
        INFORMATION_SCHEMA_SCHEMATA_VIEW.to_string(),
        INFORMATION_SCHEMA_STATISTICS_VIEW.to_string(),
        INFORMATION_SCHEMA_TABLES_VIEW.to_string(),
        INFORMATION_SCHEMA_TABLE_CONSTRAINTS_VIEW.to_string(),
        INFORMATION_SCHEMA_TRIGGERS_VIEW.to_string(),
        INFORMATION_SCHEMA_VIEWS_VIEW.to_string(),
    ]
}

pub fn mysql_schema_table_names() -> Vec<String> {
    vec![
        MYSQL_USER_VIEW.to_string(),
    ]
}

pub fn performance_schema_table_names() -> Vec<String> {
    vec![
        PERFORMANCE_SCHEMA_GLOBAL_STATUS_VIEW.to_string(),
        PERFORMANCE_SCHEMA_GLOBAL_VARIABLES_VIEW.to_string(),
        PERFORMANCE_SCHEMA_HEALTH_VIEW.to_string(),
        PERFORMANCE_SCHEMA_LOCKS_VIEW.to_string(),
        PERFORMANCE_SCHEMA_PROCESSLIST_VIEW.to_string(),
        PERFORMANCE_SCHEMA_TRANSACTIONS_VIEW.to_string(),
    ]
}

pub fn system_schema_table_names(schema: &str) -> Vec<String> {
    if is_information_schema(schema) {
        information_schema_table_names()
    } else if is_performance_schema(schema) {
        performance_schema_table_names()
    } else if is_mysql_schema(schema) {
        mysql_schema_table_names()
    } else {
        Vec::new()
    }
}

pub fn ensure_writable_schema(schema: &str) -> Result<(), ProtocolError> {
    if is_system_schema(schema) {
        return Err(ProtocolError::new(
            1036,
            SQLSTATE_GENERAL_ERROR,
            format!("Schema '{}' is read only", schema),
        ));
    }
    Ok(())
}

/// Compute the Key value (PRI/UNI/MUL/"") for a column based on index metadata.
fn compute_column_key(column_name: &str, indexes: &[IndexCatalog]) -> String {
    for idx in indexes {
        if idx.name == "PRIMARY" && idx.columns.first().is_some_and(|c| c.eq_ignore_ascii_case(column_name)) {
            return "PRI".to_string();
        }
    }
    for idx in indexes {
        if idx.name != "PRIMARY" && idx.unique && idx.columns.first().is_some_and(|c| c.eq_ignore_ascii_case(column_name)) {
            return "UNI".to_string();
        }
    }
    for idx in indexes {
        if !idx.unique && idx.columns.first().is_some_and(|c| c.eq_ignore_ascii_case(column_name)) {
            return "MUL".to_string();
        }
    }
    String::new()
}

pub fn describe_object(
    state: &ServerState,
    session: &SessionState,
    object_name: &ObjectName,
) -> Result<TextResultset, ProtocolError> {
    let (schema, table_name, columns, indexes) = load_object_definition(state, session, object_name)?;
    Ok(describe_resultset(&schema, &table_name, &columns, &indexes))
}

pub fn describe_resultset(schema: &str, table: &str, columns: &[ColumnCatalog], indexes: &[IndexCatalog]) -> TextResultset {
    let rows = columns
        .iter()
        .map(|column| {
            let key = compute_column_key(&column.name, indexes);
            vec![
                Some(column.name.clone()),
                Some(column.data_type.to_ascii_uppercase()),
                Some(if column.nullable { "YES" } else { "NO" }.to_string()),
                Some(key),
                column.default_value.clone(),
                Some(if column.auto_increment { "auto_increment".to_string() } else { String::new() }),
            ]
        })
        .collect();

    TextResultset {
        columns: vec![
            ColumnDefinition::string(schema, table, "Field"),
            ColumnDefinition::string(schema, table, "Type"),
            ColumnDefinition::string(schema, table, "Null"),
            ColumnDefinition::string(schema, table, "Key"),
            ColumnDefinition::string(schema, table, "Default"),
            ColumnDefinition::string(schema, table, "Extra"),
        ],
        rows,
    }
}

pub fn show_create_table(
    state: &ServerState,
    session: &SessionState,
    object_name: &ObjectName,
) -> Result<TextResultset, ProtocolError> {
    let (schema, table_name, columns, indexes) =
        load_object_definition(state, session, object_name)?;
    // Fetch table comment from catalog (None for views / system tables)
    let comment = state.read_catalog(session, |catalog| {
        Ok(catalog
            .get_table(&schema, &table_name)
            .ok()
            .and_then(|t| t.comment.clone()))
    })?;
    let ddl = format_create_table_statement(&table_name, &columns, &indexes, comment.as_deref());
    Ok(TextResultset {
        columns: vec![
            ColumnDefinition::string(&schema, &table_name, "Table"),
            ColumnDefinition::string(&schema, &table_name, "Create Table"),
        ],
        rows: vec![vec![Some(table_name), Some(ddl)]],
    })
}

pub fn show_indexes(
    state: &ServerState,
    session: &SessionState,
    object_name: &ObjectName,
) -> Result<TextResultset, ProtocolError> {
    let (schema, table_name, columns, indexes, rows) =
        load_object_definition_with_rows(state, session, object_name)?;
    let result_rows = show_index_rows(&schema, &table_name, &columns, &indexes, &rows)
        .into_iter()
        .map(|row| row.into_iter().map(Some).collect())
        .collect();
    Ok(TextResultset {
        columns: show_indexes_result_columns(&schema, &table_name),
        rows: result_rows,
    })
}

pub fn show_create_database(
    state: &ServerState,
    session: &SessionState,
    database_name: &str,
) -> Result<TextResultset, ProtocolError> {
    let database_name = database_name.to_string();
    state.read_catalog(session, |catalog| {
        if !catalog.database_exists(&database_name) {
            return Err(map_catalog_error(CatalogError::DatabaseNotFound(
                database_name.clone(),
            )));
        }
        Ok(TextResultset {
            columns: vec![
                ColumnDefinition::string("", "", "Database"),
                ColumnDefinition::string("", "", "Create Database"),
            ],
            rows: vec![vec![
                Some(database_name.clone()),
                Some(format!("CREATE DATABASE {}", quote_identifier(&database_name))),
            ]],
        })
    })
}

pub fn show_table_status(
    state: &ServerState,
    session: &SessionState,
    schema: &str,
) -> Result<TextResultset, ProtocolError> {
    let rows = if is_system_schema(schema) {
        system_schema_table_names(schema)
            .into_iter()
            .map(|table_name| {
                vec![
                    Some(table_name),
                    Some("FYDB".to_string()),
                    Some("10".to_string()),       // Version
                    Some("Dynamic".to_string()),   // Row_format
                    Some("0".to_string()),         // Rows
                    Some("0".to_string()),         // Avg_row_length
                    Some("0".to_string()),         // Data_length
                    Some("0".to_string()),         // Max_data_length
                    Some("0".to_string()),         // Index_length
                    Some("0".to_string()),         // Data_free
                    None,                          // Auto_increment
                    None,                          // Create_time
                    None,                          // Update_time
                    None,                          // Check_time
                    Some("utf8mb4_general_ci".to_string()),
                    None,                          // Checksum
                    Some(String::new()),           // Create_options
                    Some("SYSTEM VIEW".to_string()),
                ]
            })
            .collect()
    } else {
        state.read_catalog(session, |catalog| {
            let table_names = catalog.list_tables_owned(schema).map_err(map_catalog_error)?;
            let mut rows = table_names
                .into_iter()
                .map(|table_name| {
                    let table = catalog.get_table(schema, &table_name).map_err(map_catalog_error)?;
                    let live_rows = count_live_rows(&table.rows);
                    let auto_inc = compute_next_auto_increment(&table);
                    let num_cols = table.columns.len() as u64;
                    // Rough estimate: each row ~ num_cols * 32 bytes
                    let avg_row_len = if live_rows > 0 { num_cols * 32 } else { 0 };
                    let data_length = live_rows as u64 * avg_row_len;
                    let comment = table.comment.clone().unwrap_or_default();
                    Ok(vec![
                        Some(table_name),
                        Some("FYDB".to_string()),
                        Some("10".to_string()),       // Version
                        Some("Dynamic".to_string()),   // Row_format
                        Some(live_rows.to_string()),
                        Some(avg_row_len.to_string()),  // Avg_row_length
                        Some(data_length.to_string()),  // Data_length
                        Some("0".to_string()),         // Max_data_length
                        Some("0".to_string()),         // Index_length
                        Some("0".to_string()),         // Data_free
                        auto_inc.map(|v| v.to_string()), // Auto_increment
                        table.created_at.clone(),      // Create_time
                        table.updated_at.clone(),      // Update_time
                        None,                          // Check_time
                        Some("utf8mb4_general_ci".to_string()),
                        None,                          // Checksum
                        Some(String::new()),           // Create_options
                        Some(comment),                 // Comment
                    ])
                })
                .collect::<Result<Vec<_>, ProtocolError>>()?;

            for (view_name, _view_def) in catalog.list_views(schema) {
                rows.push(vec![
                    Some(view_name),
                    None,                          // Engine
                    None,                          // Version
                    None,                          // Row_format
                    None,                          // Rows
                    None,                          // Avg_row_length
                    None,                          // Data_length
                    None,                          // Max_data_length
                    None,                          // Index_length
                    None,                          // Data_free
                    None,                          // Auto_increment
                    None,                          // Create_time
                    None,                          // Update_time
                    None,                          // Check_time
                    Some("utf8mb4_general_ci".to_string()),
                    None,                          // Checksum
                    Some(String::new()),           // Create_options
                    Some("VIEW".to_string()),
                ]);
            }

            Ok(rows)
        })?
    };

    Ok(TextResultset {
        columns: vec![
            ColumnDefinition::string("", "", "Name"),
            ColumnDefinition::string("", "", "Engine"),
            ColumnDefinition::int64("", "", "Version"),
            ColumnDefinition::string("", "", "Row_format"),
            ColumnDefinition::int64("", "", "Rows"),
            ColumnDefinition::int64("", "", "Avg_row_length"),
            ColumnDefinition::int64("", "", "Data_length"),
            ColumnDefinition::int64("", "", "Max_data_length"),
            ColumnDefinition::int64("", "", "Index_length"),
            ColumnDefinition::int64("", "", "Data_free"),
            ColumnDefinition::int64("", "", "Auto_increment"),
            ColumnDefinition::string("", "", "Create_time"),
            ColumnDefinition::string("", "", "Update_time"),
            ColumnDefinition::string("", "", "Check_time"),
            ColumnDefinition::string("", "", "Collation"),
            ColumnDefinition::int64("", "", "Checksum"),
            ColumnDefinition::string("", "", "Create_options"),
            ColumnDefinition::string("", "", "Comment"),
        ],
        rows,
    })
}

pub fn table_maintenance_resultset(
    state: &ServerState,
    session: &SessionState,
    object_name: &ObjectName,
    operation: &str,
    checkpoint_after: bool,
) -> Result<TextResultset, ProtocolError> {
    if checkpoint_after && session.in_transaction {
        return Err(ProtocolError::new(
            1192,
            SQLSTATE_TRANSACTION_STATE,
            "cannot run OPTIMIZE TABLE inside an active transaction",
        ));
    }

    let (schema, table_name) = resolve_object_name(session, object_name)?;
    ensure_writable_schema(&schema)?;
    state.read_catalog(session, |catalog| {
        catalog
            .validate_table(&schema, &table_name)
            .map_err(map_catalog_error)
    })?;

    if checkpoint_after {
        state.checkpoint_catalog()?;
    }

    Ok(show_name_value_like_resultset(
        "",
        "",
        &["Table", "Op", "Msg_type", "Msg_text"],
        vec![vec![
            format!("{schema}.{table_name}"),
            operation.to_string(),
            "status".to_string(),
            "OK".to_string(),
        ]],
    ))
}

pub fn inspect_backup_resultset(path: &Path) -> Result<TextResultset, ProtocolError> {
    let checkpoint = load_catalog_checkpoint(path).map_err(|error| {
        ProtocolError::new(
            1105,
            SQLSTATE_GENERAL_ERROR,
            format!("failed to inspect backup {}: {error}", path.display()),
        )
    })?;

    let database_names = checkpoint.catalog.list_databases_owned();
    let table_count = database_names
        .iter()
        .map(|database| checkpoint.catalog.list_tables_owned(database).unwrap_or_default().len())
        .sum::<usize>();
    let user_count = checkpoint.catalog.list_users_owned().len();

    Ok(show_name_value_like_resultset(
        "",
        "",
        &["Field", "Value"],
        vec![
            vec!["path".to_string(), path.display().to_string()],
            vec![
                "format_version".to_string(),
                checkpoint.format_version.to_string(),
            ],
            vec![
                "created_at_unix_ms".to_string(),
                checkpoint.created_at_unix_ms.to_string(),
            ],
            vec![
                "last_applied_transaction_id".to_string(),
                checkpoint.last_applied_transaction_id.to_string(),
            ],
            vec!["log_epoch".to_string(), checkpoint.log_epoch.to_string()],
            vec![
                "database_count".to_string(),
                database_names.len().to_string(),
            ],
            vec!["table_count".to_string(), table_count.to_string()],
            vec!["user_count".to_string(), user_count.to_string()],
        ],
    ))
}

pub fn load_object_columns(
    state: &ServerState,
    session: &SessionState,
    object_name: &ObjectName,
) -> Result<(String, String, Vec<ColumnCatalog>), ProtocolError> {
    let (schema, table_name, columns, _) = load_object_definition(state, session, object_name)?;
    Ok((schema, table_name, columns))
}

pub fn load_object_definition(
    state: &ServerState,
    session: &SessionState,
    object_name: &ObjectName,
) -> Result<(String, String, Vec<ColumnCatalog>, Vec<IndexCatalog>), ProtocolError> {
    let (schema, table_name, columns, indexes, _) =
        load_object_definition_with_rows(state, session, object_name)?;
    Ok((schema, table_name, columns, indexes))
}

pub fn load_object_definition_with_rows(
    state: &ServerState,
    session: &SessionState,
    object_name: &ObjectName,
) -> Result<(String, String, Vec<ColumnCatalog>, Vec<IndexCatalog>, Vec<Row>), ProtocolError> {
    let (schema, table_name) = resolve_object_name(session, object_name)?;
    if let Some(view) = system_schema_view(state, session, &schema, &table_name)? {
        return Ok((schema, view.name, view.columns, Vec::new(), Vec::new()));
    }

    // Check if it's a user-defined view — if so, resolve the underlying table's definition
    let view_body = state.read_catalog(session, |catalog| {
        Ok(catalog.get_view(&schema, &table_name).map(|s| s.to_string()))
    })?;
    if let Some(body) = view_body {
        // Try to get the underlying table from the view body.
        // Parse the minimal statement to find the table name.
        let underlying = match fydb_sql::parse_minimal(&body) {
            fydb_sql::MinimalStatement::SelectAllFrom { name, .. } => Some(name),
            _ => None,
        };
        if let Some(underlying_name) = underlying {
            let (ul_schema, ul_table) = resolve_object_name(session, &underlying_name)?;
            if let Ok(ul_table_cat) = state.read_catalog(session, |catalog| {
                catalog.get_table(&ul_schema, &ul_table).map_err(map_catalog_error)
            }) {
                // Return the underlying table's columns/indexes so SHOW COLUMNS shows Key=PRI
                return Ok((schema, table_name, ul_table_cat.columns, ul_table_cat.indexes, Vec::new()));
            }
        }
        // Fallback: return empty columns/indexes for the view
        return Ok((schema, table_name, Vec::new(), Vec::new(), Vec::new()));
    }

    let table = state.read_catalog(session, |catalog| {
        catalog.get_table(&schema, &table_name).map_err(map_catalog_error)
    })?;
    Ok((schema, table_name, table.columns, table.indexes, table.rows))
}

pub fn format_create_table_statement(
    table_name: &str,
    columns: &[ColumnCatalog],
    indexes: &[IndexCatalog],
    comment: Option<&str>,
) -> String {
    let mut definitions = columns
        .iter()
        .map(|column| {
            let mut definition = format!(
                "{} {}",
                quote_identifier(&column.name),
                column.data_type.to_ascii_uppercase()
            );
            if !column.nullable {
                definition.push_str(" NOT NULL");
            }
            if column.auto_increment {
                definition.push_str(" AUTO_INCREMENT");
            }
            if let Some(default_value) = &column.default_value {
                definition.push_str(" DEFAULT ");
                definition.push_str(&quote_literal(default_value));
            }
            definition
        })
        .collect::<Vec<_>>();
    definitions.extend(indexes.iter().map(format_index_definition));
    let mut result = format!(
        "CREATE TABLE {} ({}) ENGINE=FYDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci",
        quote_identifier(table_name),
        definitions.join(", ")
    );
    if let Some(c) = comment {
        if !c.is_empty() {
            result.push_str(" COMMENT=");
            result.push_str(&quote_literal(c));
        }
    }
    result
}

pub fn quote_identifier(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

pub fn quote_literal(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
}

pub fn system_schema_view(
    state: &ServerState,
    session: &SessionState,
    schema: &str,
    table_name: &str,
) -> Result<Option<SystemView>, ProtocolError> {
    if is_information_schema(schema) {
        let view = state.read_catalog(session, |catalog| build_information_schema_view(catalog, table_name))?;
        if view.is_some() {
            return Ok(view);
        }
        // Return empty stub for any unrecognized information_schema table
        // so that GUI clients don't get "Unknown database" errors.
        return Ok(Some(SystemView {
            name: table_name.to_ascii_lowercase(),
            columns: Vec::new(),
            rows: Vec::new(),
        }));
    }
    if is_performance_schema(schema) {
        return build_performance_schema_view(state, session, table_name).map(Some);
    }
    if is_mysql_schema(schema) {
        return state.read_catalog(session, |catalog| build_mysql_schema_view(catalog, table_name));
    }
    Ok(None)
}

pub fn build_information_schema_view(
    catalog: &Catalog,
    table_name: &str,
) -> Result<Option<SystemView>, ProtocolError> {
    match table_name.to_ascii_lowercase().as_str() {
        INFORMATION_SCHEMA_SCHEMATA_VIEW => Ok(Some(build_information_schema_schemata_view(catalog))),
        INFORMATION_SCHEMA_TABLES_VIEW => Ok(Some(build_information_schema_tables_view(catalog)?)),
        INFORMATION_SCHEMA_COLUMNS_VIEW => {
            Ok(Some(build_information_schema_columns_view(catalog)?))
        }
        INFORMATION_SCHEMA_STATISTICS_VIEW => {
            Ok(Some(build_information_schema_statistics_view(catalog)?))
        }
        INFORMATION_SCHEMA_TRIGGERS_VIEW => Ok(Some(build_information_schema_triggers_view())),
        INFORMATION_SCHEMA_FILES_VIEW => Ok(Some(build_information_schema_files_view())),
        INFORMATION_SCHEMA_PARTITIONS_VIEW => Ok(Some(build_information_schema_partitions_view())),
        INFORMATION_SCHEMA_ROUTINES_VIEW => Ok(Some(build_information_schema_routines_view(catalog))),
        INFORMATION_SCHEMA_PARAMETERS_VIEW => Ok(Some(build_information_schema_parameters_view(catalog))),
        INFORMATION_SCHEMA_EVENTS_VIEW => Ok(Some(build_information_schema_events_view(catalog))),
        INFORMATION_SCHEMA_VIEWS_VIEW => Ok(Some(build_information_schema_views_view(catalog))),
        INFORMATION_SCHEMA_KEY_COLUMN_USAGE_VIEW => Ok(Some(build_information_schema_key_column_usage_view(catalog)?)),
        INFORMATION_SCHEMA_TABLE_CONSTRAINTS_VIEW => Ok(Some(build_information_schema_table_constraints_view(catalog)?)),
        INFORMATION_SCHEMA_REFERENTIAL_CONSTRAINTS_VIEW => Ok(Some(build_empty_system_view(INFORMATION_SCHEMA_REFERENTIAL_CONSTRAINTS_VIEW, vec![
            col_text("CONSTRAINT_CATALOG"), col_text("CONSTRAINT_SCHEMA"), col_text("CONSTRAINT_NAME"),
            col_text("UNIQUE_CONSTRAINT_CATALOG"), col_text("UNIQUE_CONSTRAINT_SCHEMA"), col_text("UNIQUE_CONSTRAINT_NAME"),
            col_text("MATCH_OPTION"), col_text("UPDATE_RULE"), col_text("DELETE_RULE"),
            col_text("TABLE_NAME"), col_text("REFERENCED_TABLE_NAME"),
        ]))),
        INFORMATION_SCHEMA_CHARACTER_SETS_VIEW => Ok(Some(build_character_sets_view())),
        INFORMATION_SCHEMA_COLLATIONS_VIEW => Ok(Some(build_collations_view())),
        INFORMATION_SCHEMA_COLLATION_CHARACTER_SET_APPLICABILITY_VIEW => Ok(Some(build_collation_character_set_applicability_view())),
        INFORMATION_SCHEMA_ENGINES_VIEW => Ok(Some(build_engines_view())),
        INFORMATION_SCHEMA_PROCESSLIST_VIEW_NAME => Ok(Some(build_empty_system_view("processlist", vec![
            col_int("ID"), col_text("USER"), col_text("HOST"), col_text("DB"),
            col_text("COMMAND"), col_int("TIME"), col_text("STATE"), col_text("INFO"),
        ]))),
        _ => Ok(None),
    }
}

pub fn build_mysql_schema_view(
    catalog: &Catalog,
    table_name: &str,
) -> Result<Option<SystemView>, ProtocolError> {
    match table_name.to_ascii_lowercase().as_str() {
        MYSQL_USER_VIEW => Ok(Some(build_mysql_user_view(catalog))),
        _ => Ok(None),
    }
}

pub fn build_information_schema_schemata_view(catalog: &Catalog) -> SystemView {
    let rows = catalog
        .list_databases_owned()
        .into_iter()
        .map(|schema| {
            vec![
                schema,
                "utf8mb4".to_string(),
                "utf8mb4_general_ci".to_string(),
            ]
        })
        .collect();

    SystemView {
        name: INFORMATION_SCHEMA_SCHEMATA_VIEW.to_string(),
        columns: information_schema_schemata_view_columns(),
        rows,
    }
}

pub fn build_performance_schema_view(
    state: &ServerState,
    session: &SessionState,
    table_name: &str,
) -> Result<SystemView, ProtocolError> {
    match table_name.to_ascii_lowercase().as_str() {
        PERFORMANCE_SCHEMA_GLOBAL_STATUS_VIEW => Ok(SystemView {
            name: PERFORMANCE_SCHEMA_GLOBAL_STATUS_VIEW.to_string(),
            columns: performance_schema_name_value_view_columns(),
            rows: status_rows(state),
        }),
        PERFORMANCE_SCHEMA_GLOBAL_VARIABLES_VIEW => Ok(SystemView {
            name: PERFORMANCE_SCHEMA_GLOBAL_VARIABLES_VIEW.to_string(),
            columns: performance_schema_name_value_view_columns(),
            rows: variable_rows(state, session),
        }),
        PERFORMANCE_SCHEMA_HEALTH_VIEW => Ok(SystemView {
            name: PERFORMANCE_SCHEMA_HEALTH_VIEW.to_string(),
            columns: performance_schema_health_view_columns(),
            rows: health_rows(state),
        }),
        PERFORMANCE_SCHEMA_LOCKS_VIEW => Ok(SystemView {
            name: PERFORMANCE_SCHEMA_LOCKS_VIEW.to_string(),
            columns: performance_schema_locks_view_columns(),
            rows: lock_rows(state.list_visible_locks(session)?),
        }),
        PERFORMANCE_SCHEMA_PROCESSLIST_VIEW => Ok(SystemView {
            name: PERFORMANCE_SCHEMA_PROCESSLIST_VIEW.to_string(),
            columns: performance_schema_processlist_view_columns(),
            rows: processlist_rows(state.list_visible_sessions(session)?),
        }),
        PERFORMANCE_SCHEMA_TRANSACTIONS_VIEW => Ok(SystemView {
            name: PERFORMANCE_SCHEMA_TRANSACTIONS_VIEW.to_string(),
            columns: performance_schema_transactions_view_columns(),
            rows: transaction_rows(state.list_visible_transactions(session)?),
        }),
        _ => Err(map_catalog_error(CatalogError::TableNotFound(
            table_name.to_string(),
        ))),
    }
}

pub fn build_information_schema_tables_view(catalog: &Catalog) -> Result<SystemView, ProtocolError> {
    let mut rows = Vec::new();
    for schema in catalog.list_databases_owned() {
        if is_system_schema(&schema) {
            continue;
        }
        let table_names = catalog.list_tables_owned(&schema).map_err(map_catalog_error)?;
        for table_name in table_names {
            let table = catalog
                .get_table(&schema, &table_name)
                .map_err(map_catalog_error)?;
            let auto_inc = compute_next_auto_increment(&table)
                .map(|v| v.to_string())
                .unwrap_or_default();
            let comment = table.comment.clone().unwrap_or_default();
            let create_time = table.created_at.clone().unwrap_or_default();
            let update_time = table.updated_at.clone().unwrap_or_default();
            rows.push(vec![
                schema.clone(),
                table_name,
                "BASE TABLE".to_string(),
                "FYDB".to_string(),
                count_live_rows(&table.rows).to_string(),
                auto_inc,
                "utf8mb4_general_ci".to_string(),
                String::new(),
                comment,
                create_time,
                update_time,
            ]);
        }

        for (view_name, _view_def) in catalog.list_views(&schema) {
            rows.push(vec![
                schema.clone(),
                view_name,
                "VIEW".to_string(),
                String::new(),
                "0".to_string(),
                String::new(),
                "utf8mb4_general_ci".to_string(),
                String::new(),
                "VIEW".to_string(),
                String::new(),
                String::new(),
            ]);
        }
    }

    for view_name in information_schema_table_names() {
        rows.push(vec![
            INFORMATION_SCHEMA_NAME.to_string(),
            view_name,
            "SYSTEM VIEW".to_string(),
            "FYDB".to_string(),
            "0".to_string(),
            String::new(),
            "utf8mb4_general_ci".to_string(),
            String::new(),
            "SYSTEM VIEW".to_string(),
            String::new(),
            String::new(),
        ]);
    }
    for view_name in performance_schema_table_names() {
        rows.push(vec![
            PERFORMANCE_SCHEMA_NAME.to_string(),
            view_name,
            "SYSTEM VIEW".to_string(),
            "FYDB".to_string(),
            "0".to_string(),
            String::new(),
            "utf8mb4_general_ci".to_string(),
            String::new(),
            "SYSTEM VIEW".to_string(),
            String::new(),
            String::new(),
        ]);
    }

    Ok(SystemView {
        name: INFORMATION_SCHEMA_TABLES_VIEW.to_string(),
        columns: information_schema_tables_view_columns(),
        rows,
    })
}

pub fn build_information_schema_columns_view(catalog: &Catalog) -> Result<SystemView, ProtocolError> {
    let mut rows = Vec::new();
    for schema in catalog.list_databases_owned() {
        if is_system_schema(&schema) {
            continue;
        }
        let table_names = catalog.list_tables_owned(&schema).map_err(map_catalog_error)?;
        for table_name in table_names {
            let table = catalog
                .get_table(&schema, &table_name)
                .map_err(map_catalog_error)?;
            append_column_rows(&mut rows, &schema, &table_name, &table.columns, &table.indexes);
        }
    }

    for (view_schema, view_name, columns) in system_view_definitions() {
        append_column_rows(&mut rows, &view_schema, &view_name, &columns, &[]);
    }

    Ok(SystemView {
        name: INFORMATION_SCHEMA_COLUMNS_VIEW.to_string(),
        columns: information_schema_columns_view_columns(),
        rows,
    })
}

pub fn build_information_schema_statistics_view(catalog: &Catalog) -> Result<SystemView, ProtocolError> {
    let mut rows = Vec::new();
    for schema in catalog.list_databases_owned() {
        if is_system_schema(&schema) {
            continue;
        }
        let table_names = catalog.list_tables_owned(&schema).map_err(map_catalog_error)?;
        for table_name in table_names {
            let table = catalog
                .get_table(&schema, &table_name)
                .map_err(map_catalog_error)?;
            rows.extend(statistics_rows(
                &schema,
                &table_name,
                &table.columns,
                &table.indexes,
                &table.rows,
            ));
        }
    }

    Ok(SystemView {
        name: INFORMATION_SCHEMA_STATISTICS_VIEW.to_string(),
        columns: information_schema_statistics_view_columns(),
        rows,
    })
}

pub fn build_information_schema_triggers_view() -> SystemView {
    SystemView {
        name: INFORMATION_SCHEMA_TRIGGERS_VIEW.to_string(),
        columns: information_schema_triggers_view_columns(),
        rows: Vec::new(),
    }
}

pub fn information_schema_triggers_view_columns() -> Vec<ColumnCatalog> {
    fn col(name: &str, nullable: bool) -> ColumnCatalog {
        ColumnCatalog {
            name: name.to_string(),
            data_type: "TEXT".to_string(),
            nullable,
            default_value: None,
            auto_increment: false,
        }
    }
    vec![
        col("TRIGGER_CATALOG", true),
        col("TRIGGER_SCHEMA", true),
        col("TRIGGER_NAME", false),
        col("EVENT_MANIPULATION", false),
        col("EVENT_OBJECT_CATALOG", true),
        col("EVENT_OBJECT_SCHEMA", true),
        col("EVENT_OBJECT_TABLE", true),
        ColumnCatalog { name: "ACTION_ORDER".to_string(), data_type: "BIGINT".to_string(), nullable: false, default_value: None, auto_increment: false },
        col("ACTION_CONDITION", true),
        col("ACTION_STATEMENT", false),
        col("ACTION_ORIENTATION", false),
        col("ACTION_TIMING", false),
        col("ACTION_REFERENCE_OLD_TABLE", true),
        col("ACTION_REFERENCE_NEW_TABLE", true),
        col("ACTION_REFERENCE_OLD_ROW", false),
        col("ACTION_REFERENCE_NEW_ROW", false),
        ColumnCatalog { name: "CREATED".to_string(), data_type: "DATETIME".to_string(), nullable: true, default_value: None, auto_increment: false },
        col("SQL_MODE", false),
        col("DEFINER", false),
        col("CHARACTER_SET_CLIENT", false),
        col("COLLATION_CONNECTION", false),
        col("DATABASE_COLLATION", false),
    ]
}

pub fn build_information_schema_files_view() -> SystemView {
    SystemView {
        name: INFORMATION_SCHEMA_FILES_VIEW.to_string(),
        columns: information_schema_files_view_columns(),
        rows: Vec::new(),
    }
}

pub fn build_information_schema_partitions_view() -> SystemView {
    SystemView {
        name: INFORMATION_SCHEMA_PARTITIONS_VIEW.to_string(),
        columns: information_schema_partitions_view_columns(),
        rows: Vec::new(),
    }
}

pub fn information_schema_partitions_view_columns() -> Vec<ColumnCatalog> {
    fn col(name: &str, data_type: &str, nullable: bool) -> ColumnCatalog {
        ColumnCatalog {
            name: name.to_string(),
            data_type: data_type.to_string(),
            nullable,
            default_value: None,
            auto_increment: false,
        }
    }
    vec![
        col("TABLE_CATALOG", "TEXT", true),
        col("TABLE_SCHEMA", "TEXT", false),
        col("TABLE_NAME", "TEXT", false),
        col("PARTITION_NAME", "TEXT", true),
        col("SUBPARTITION_NAME", "TEXT", true),
        col("PARTITION_ORDINAL_POSITION", "BIGINT", true),
        col("SUBPARTITION_ORDINAL_POSITION", "BIGINT", true),
        col("PARTITION_METHOD", "TEXT", true),
        col("SUBPARTITION_METHOD", "TEXT", true),
        col("PARTITION_EXPRESSION", "TEXT", true),
        col("SUBPARTITION_EXPRESSION", "TEXT", true),
        col("PARTITION_DESCRIPTION", "TEXT", true),
        col("TABLE_ROWS", "BIGINT", true),
        col("AVG_ROW_LENGTH", "BIGINT", true),
        col("DATA_LENGTH", "BIGINT", true),
        col("MAX_DATA_LENGTH", "BIGINT", true),
        col("INDEX_LENGTH", "BIGINT", true),
        col("DATA_FREE", "BIGINT", true),
        col("CREATE_TIME", "DATETIME", true),
        col("UPDATE_TIME", "DATETIME", true),
        col("CHECK_TIME", "DATETIME", true),
        col("CHECKSUM", "BIGINT", true),
        col("PARTITION_COMMENT", "TEXT", false),
        col("NODEGROUP", "TEXT", true),
        col("TABLESPACE_NAME", "TEXT", true),
    ]
}

pub fn information_schema_files_view_columns() -> Vec<ColumnCatalog> {
    fn col(name: &str, data_type: &str, nullable: bool) -> ColumnCatalog {
        ColumnCatalog {
            name: name.to_string(),
            data_type: data_type.to_string(),
            nullable,
            default_value: None,
            auto_increment: false,
        }
    }
    vec![
        col("FILE_ID", "BIGINT", true),
        col("FILE_NAME", "TEXT", true),
        col("FILE_TYPE", "TEXT", false),
        col("TABLESPACE_NAME", "TEXT", true),
        col("TABLE_CATALOG", "TEXT", true),
        col("TABLE_SCHEMA", "TEXT", true),
        col("TABLE_NAME", "TEXT", true),
        col("LOGFILE_GROUP_NAME", "TEXT", true),
        col("LOGFILE_GROUP_NUMBER", "BIGINT", true),
        col("ENGINE", "TEXT", false),
        col("FULLTEXT_KEYS", "TEXT", true),
        col("DELETED_ROWS", "BIGINT", true),
        col("UPDATE_COUNT", "BIGINT", true),
        col("FREE_EXTENTS", "BIGINT", true),
        col("TOTAL_EXTENTS", "BIGINT", true),
        col("EXTENT_SIZE", "BIGINT", false),
        col("INITIAL_SIZE", "BIGINT", true),
        col("MAXIMUM_SIZE", "BIGINT", true),
        col("AUTOEXTEND_SIZE", "BIGINT", true),
        col("CREATION_TIME", "DATETIME", true),
        col("LAST_UPDATE_TIME", "DATETIME", true),
        col("LAST_ACCESS_TIME", "DATETIME", true),
        col("RECOVER_TIME", "BIGINT", true),
        col("TRANSACTION_COUNTER", "BIGINT", true),
        col("VERSION", "BIGINT", true),
        col("ROW_FORMAT", "TEXT", true),
        col("TABLE_ROWS", "BIGINT", true),
        col("AVG_ROW_LENGTH", "BIGINT", true),
        col("DATA_LENGTH", "BIGINT", true),
        col("MAX_DATA_LENGTH", "BIGINT", true),
        col("INDEX_LENGTH", "BIGINT", true),
        col("DATA_FREE", "BIGINT", true),
        col("CREATE_TIME", "DATETIME", true),
        col("UPDATE_TIME", "DATETIME", true),
        col("CHECK_TIME", "DATETIME", true),
        col("CHECKSUM", "BIGINT", true),
        col("STATUS", "TEXT", false),
        col("EXTRA", "TEXT", true),
    ]
}

pub fn build_mysql_user_view(catalog: &Catalog) -> SystemView {
    let rows = catalog
        .list_users_owned()
        .into_iter()
        .map(|user| {
            vec![
                user.username.clone(),        // user
                "%".to_string(),              // host
                String::new(),                // ssl_type
                String::new(),                // ssl_cipher
                String::new(),                // x509_issuer
                String::new(),                // x509_subject
                "0".to_string(),              // max_questions
                "0".to_string(),              // max_updates
                "0".to_string(),              // max_connections
                if user.superuser { "Y" } else { "N" }.to_string(), // super_priv
                "0".to_string(),              // max_user_connections
                if user.superuser { "Y" } else { "N" }.to_string(), // Select_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Insert_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Update_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Delete_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Create_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Drop_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Reload_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Shutdown_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Process_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // File_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Grant_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // References_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Index_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Alter_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Show_db_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Create_tmp_table_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Lock_tables_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Execute_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Repl_slave_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Repl_client_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Create_view_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Show_view_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Create_routine_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Alter_routine_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Create_user_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Event_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Trigger_priv
                if user.superuser { "Y" } else { "N" }.to_string(), // Create_tablespace_priv
                "mysql_native_password".to_string(),                // plugin
                String::new(),                // authentication_string
                "N".to_string(),              // password_expired
                String::new(),                // password_last_changed
                String::new(),                // password_lifetime
                "N".to_string(),              // account_locked
            ]
        })
        .collect();

    SystemView {
        name: MYSQL_USER_VIEW.to_string(),
        columns: mysql_user_view_columns(),
        rows,
    }
}

pub fn mysql_user_view_columns() -> Vec<ColumnCatalog> {
    fn col(name: &str) -> ColumnCatalog {
        ColumnCatalog {
            name: name.to_string(),
            data_type: "TEXT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        }
    }
    vec![
        col("user"),
        col("host"),
        col("ssl_type"),
        col("ssl_cipher"),
        col("x509_issuer"),
        col("x509_subject"),
        col("max_questions"),
        col("max_updates"),
        col("max_connections"),
        col("super_priv"),
        col("max_user_connections"),
        col("Select_priv"),
        col("Insert_priv"),
        col("Update_priv"),
        col("Delete_priv"),
        col("Create_priv"),
        col("Drop_priv"),
        col("Reload_priv"),
        col("Shutdown_priv"),
        col("Process_priv"),
        col("File_priv"),
        col("Grant_priv"),
        col("References_priv"),
        col("Index_priv"),
        col("Alter_priv"),
        col("Show_db_priv"),
        col("Create_tmp_table_priv"),
        col("Lock_tables_priv"),
        col("Execute_priv"),
        col("Repl_slave_priv"),
        col("Repl_client_priv"),
        col("Create_view_priv"),
        col("Show_view_priv"),
        col("Create_routine_priv"),
        col("Alter_routine_priv"),
        col("Create_user_priv"),
        col("Event_priv"),
        col("Trigger_priv"),
        col("Create_tablespace_priv"),
        col("plugin"),
        col("authentication_string"),
        col("password_expired"),
        col("password_last_changed"),
        col("password_lifetime"),
        col("account_locked"),
    ]
}

pub fn system_view_definitions() -> Vec<(String, String, Vec<ColumnCatalog>)> {
    let mut definitions = vec![
        (
            INFORMATION_SCHEMA_NAME.to_string(),
            INFORMATION_SCHEMA_COLUMNS_VIEW.to_string(),
            information_schema_columns_view_columns(),
        ),
        (
            INFORMATION_SCHEMA_NAME.to_string(),
            INFORMATION_SCHEMA_FILES_VIEW.to_string(),
            information_schema_files_view_columns(),
        ),
        (
            INFORMATION_SCHEMA_NAME.to_string(),
            INFORMATION_SCHEMA_PARTITIONS_VIEW.to_string(),
            information_schema_partitions_view_columns(),
        ),
        (
            INFORMATION_SCHEMA_NAME.to_string(),
            INFORMATION_SCHEMA_PARAMETERS_VIEW.to_string(),
            information_schema_parameters_view_columns(),
        ),
        (
            INFORMATION_SCHEMA_NAME.to_string(),
            INFORMATION_SCHEMA_SCHEMATA_VIEW.to_string(),
            information_schema_schemata_view_columns(),
        ),
        (
            INFORMATION_SCHEMA_NAME.to_string(),
            INFORMATION_SCHEMA_STATISTICS_VIEW.to_string(),
            information_schema_statistics_view_columns(),
        ),
        (
            INFORMATION_SCHEMA_NAME.to_string(),
            INFORMATION_SCHEMA_TABLES_VIEW.to_string(),
            information_schema_tables_view_columns(),
        ),
        (
            INFORMATION_SCHEMA_NAME.to_string(),
            INFORMATION_SCHEMA_TRIGGERS_VIEW.to_string(),
            information_schema_triggers_view_columns(),
        ),
        (
            MYSQL_SCHEMA_NAME.to_string(),
            MYSQL_USER_VIEW.to_string(),
            mysql_user_view_columns(),
        ),
    ];
    definitions.extend(performance_schema_view_definitions());
    definitions
}

pub fn information_schema_schemata_view_columns() -> Vec<ColumnCatalog> {
    vec![
        ColumnCatalog {
            name: "SCHEMA_NAME".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "DEFAULT_CHARACTER_SET_NAME".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "DEFAULT_COLLATION_NAME".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
    ]
}

pub fn performance_schema_view_definitions() -> Vec<(String, String, Vec<ColumnCatalog>)> {
    vec![
        (
            PERFORMANCE_SCHEMA_NAME.to_string(),
            PERFORMANCE_SCHEMA_GLOBAL_STATUS_VIEW.to_string(),
            performance_schema_name_value_view_columns(),
        ),
        (
            PERFORMANCE_SCHEMA_NAME.to_string(),
            PERFORMANCE_SCHEMA_GLOBAL_VARIABLES_VIEW.to_string(),
            performance_schema_name_value_view_columns(),
        ),
        (
            PERFORMANCE_SCHEMA_NAME.to_string(),
            PERFORMANCE_SCHEMA_HEALTH_VIEW.to_string(),
            performance_schema_health_view_columns(),
        ),
        (
            PERFORMANCE_SCHEMA_NAME.to_string(),
            PERFORMANCE_SCHEMA_LOCKS_VIEW.to_string(),
            performance_schema_locks_view_columns(),
        ),
        (
            PERFORMANCE_SCHEMA_NAME.to_string(),
            PERFORMANCE_SCHEMA_PROCESSLIST_VIEW.to_string(),
            performance_schema_processlist_view_columns(),
        ),
        (
            PERFORMANCE_SCHEMA_NAME.to_string(),
            PERFORMANCE_SCHEMA_TRANSACTIONS_VIEW.to_string(),
            performance_schema_transactions_view_columns(),
        ),
    ]
}

pub fn information_schema_tables_view_columns() -> Vec<ColumnCatalog> {
    vec![
        ColumnCatalog {
            name: "TABLE_SCHEMA".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "TABLE_NAME".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "TABLE_TYPE".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "ENGINE".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "TABLE_ROWS".to_string(),
            data_type: "INT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "AUTO_INCREMENT".to_string(),
            data_type: "BIGINT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "TABLE_COLLATION".to_string(),
            data_type: "TEXT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "CREATE_OPTIONS".to_string(),
            data_type: "TEXT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "TABLE_COMMENT".to_string(),
            data_type: "TEXT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "CREATE_TIME".to_string(),
            data_type: "TEXT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "UPDATE_TIME".to_string(),
            data_type: "TEXT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
    ]
}

pub fn information_schema_columns_view_columns() -> Vec<ColumnCatalog> {
    vec![
        ColumnCatalog {
            name: "TABLE_SCHEMA".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "TABLE_NAME".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "COLUMN_NAME".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "ORDINAL_POSITION".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "COLUMN_TYPE".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "DATA_TYPE".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "IS_NULLABLE".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "COLUMN_DEFAULT".to_string(),
            data_type: "TEXT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "COLUMN_KEY".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "EXTRA".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
    ]
}

pub fn information_schema_statistics_view_columns() -> Vec<ColumnCatalog> {
    vec![
        ColumnCatalog {
            name: "TABLE_SCHEMA".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "TABLE_NAME".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "NON_UNIQUE".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "INDEX_NAME".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "SEQ_IN_INDEX".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "COLUMN_NAME".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "COLLATION".to_string(),
            data_type: "TEXT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "CARDINALITY".to_string(),
            data_type: "INT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "SUB_PART".to_string(),
            data_type: "INT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "PACKED".to_string(),
            data_type: "TEXT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "NULLABLE".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "INDEX_TYPE".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "COMMENT".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "INDEX_COMMENT".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
    ]
}

pub fn information_schema_parameters_view_columns() -> Vec<ColumnCatalog> {
    vec![
        col_text("SPECIFIC_CATALOG"),
        col_text("SPECIFIC_SCHEMA"),
        col_text("SPECIFIC_NAME"),
        col_int("ORDINAL_POSITION"),
        col_text("PARAMETER_MODE"),
        col_text("PARAMETER_NAME"),
        col_text("DATA_TYPE"),
        col_text("CHARACTER_MAXIMUM_LENGTH"),
        col_text("CHARACTER_OCTET_LENGTH"),
        col_text("NUMERIC_PRECISION"),
        col_text("NUMERIC_SCALE"),
        col_text("DATETIME_PRECISION"),
        col_text("CHARACTER_SET_NAME"),
        col_text("COLLATION_NAME"),
        col_text("DTD_IDENTIFIER"),
        col_text("ROUTINE_TYPE"),
    ]
}

pub fn performance_schema_name_value_view_columns() -> Vec<ColumnCatalog> {
    vec![
        ColumnCatalog {
            name: "VARIABLE_NAME".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "VARIABLE_VALUE".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
    ]
}

pub fn performance_schema_health_view_columns() -> Vec<ColumnCatalog> {
    vec![
        ColumnCatalog {
            name: "STATUS".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "DETAIL".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "ACTIVE_TRANSACTIONS".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "WRITE_LOCKS".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "LIVE_SESSIONS".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
    ]
}

pub fn performance_schema_locks_view_columns() -> Vec<ColumnCatalog> {
    vec![
        ColumnCatalog {
            name: "RESOURCE_KEY".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "LOCK_MODE".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "OWNERS".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
    ]
}

pub fn performance_schema_processlist_view_columns() -> Vec<ColumnCatalog> {
    vec![
        ColumnCatalog {
            name: "ID".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "USER".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "DB".to_string(),
            data_type: "TEXT".to_string(),
            nullable: true,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "COMMAND".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "PHASE".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "IN_TRANSACTION".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "TX_ISOLATION".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
    ]
}

pub fn performance_schema_transactions_view_columns() -> Vec<ColumnCatalog> {
    vec![
        ColumnCatalog {
            name: "SESSION_ID".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "TRANSACTION_ID".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "SNAPSHOT_TRANSACTION_ID".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "TX_ISOLATION".to_string(),
            data_type: "TEXT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "PENDING_MUTATIONS".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "LOCK_KEYS".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
        ColumnCatalog {
            name: "SAVEPOINTS".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        },
    ]
}

pub fn append_column_rows(
    rows: &mut Vec<Vec<String>>,
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    indexes: &[IndexCatalog],
) {
    for (index, column) in columns.iter().enumerate() {
        let column_type = column.data_type.to_ascii_uppercase();
        let data_type = column_type
            .split('(')
            .next()
            .unwrap_or(&column_type)
            .trim()
            .to_string();

        // Determine COLUMN_KEY: PRI > UNI > MUL > ""
        let column_key = if indexes.iter().any(|idx| idx.name == "PRIMARY" && idx.columns.first().map(|c| c.eq_ignore_ascii_case(&column.name)).unwrap_or(false)) {
            "PRI"
        } else if indexes.iter().any(|idx| idx.unique && idx.name != "PRIMARY" && idx.columns.first().map(|c| c.eq_ignore_ascii_case(&column.name)).unwrap_or(false)) {
            "UNI"
        } else if indexes.iter().any(|idx| !idx.unique && idx.columns.first().map(|c| c.eq_ignore_ascii_case(&column.name)).unwrap_or(false)) {
            "MUL"
        } else {
            ""
        };

        let extra = if column.auto_increment { "auto_increment" } else { "" };

        rows.push(vec![
            schema.to_string(),
            table_name.to_string(),
            column.name.clone(),
            (index + 1).to_string(),
            column_type,
            data_type,
            if column.nullable { "YES" } else { "NO" }.to_string(),
            column.default_value.clone().unwrap_or_default(),
            column_key.to_string(),
            extra.to_string(),
        ]);
    }
}

pub fn show_name_value_resultset(
    schema: &str,
    table: &str,
    name_column: &str,
    value_column: &str,
    rows: Vec<Vec<String>>,
) -> TextResultset {
    TextResultset {
        columns: vec![
            ColumnDefinition::string(schema, table, name_column),
            ColumnDefinition::string(schema, table, value_column),
        ],
        rows: rows
            .into_iter()
            .map(|row| row.into_iter().map(Some).collect())
            .collect(),
    }
}

pub fn status_rows(state: &ServerState) -> Vec<Vec<String>> {
    let redo_records = state.redo_record_count.load(Ordering::Relaxed).to_string();
    let undo_records = state.undo_record_count.load(Ordering::Relaxed).to_string();
    let redo_log_bytes = std::fs::metadata(&*state.redo_log_path)
        .map(|metadata| metadata.len().to_string())
        .unwrap_or_else(|_| "0".to_string());
    let undo_log_bytes = std::fs::metadata(&*state.undo_log_path)
        .map(|metadata| metadata.len().to_string())
        .unwrap_or_else(|_| "0".to_string());

    vec![
        vec![
            "Active_transactions".to_string(),
            state.transaction_contexts.read().len().to_string(),
        ],
        vec![
            "Catalog_version".to_string(),
            state.catalog_version.load(Ordering::SeqCst).to_string(),
        ],
        vec![
            "Last_checkpoint_transaction_id".to_string(),
            state
                .last_checkpoint_transaction_id
                .load(Ordering::SeqCst)
                .to_string(),
        ],
        vec![
            "Last_committed_transaction_id".to_string(),
            state
                .last_committed_transaction_id
                .load(Ordering::SeqCst)
                .to_string(),
        ],
        vec![
            "Max_connections".to_string(),
            state.max_connections().to_string(),
        ],
        vec!["Redo_log_bytes".to_string(), redo_log_bytes],
        vec!["Redo_log_records".to_string(), redo_records],
        vec![
            "Slow_queries".to_string(),
            state.slow_queries.load(Ordering::Relaxed).to_string(),
        ],
        vec![
            "Total_queries".to_string(),
            state.total_queries.load(Ordering::Relaxed).to_string(),
        ],
        vec![
            "Uncheckpointed_commits".to_string(),
            state.uncheckpointed_commits.load(Ordering::SeqCst).to_string(),
        ],
        vec!["Undo_log_bytes".to_string(), undo_log_bytes],
        vec!["Undo_log_records".to_string(), undo_records],
        vec![
            "Uptime".to_string(),
            state.uptime_seconds().to_string(),
        ],
        vec![
            "Wait_for_dependencies".to_string(),
            state.wait_for_graph.lock().len().to_string(),
        ],
        vec![
            "Write_locks".to_string(),
            state.write_locks.lock().len().to_string(),
        ],
    ]
}

// (health_rows moved to runtime_views.rs)

// ── Helper functions for building system views ──

fn col_text(name: &str) -> ColumnCatalog {
    ColumnCatalog {
        name: name.to_string(),
        data_type: "TEXT".to_string(),
        nullable: true,
        default_value: None,
        auto_increment: false,
    }
}

fn col_int(name: &str) -> ColumnCatalog {
    ColumnCatalog {
        name: name.to_string(),
        data_type: "BIGINT".to_string(),
        nullable: true,
        default_value: None,
        auto_increment: false,
    }
}

fn build_empty_system_view(name: &str, columns: Vec<ColumnCatalog>) -> SystemView {
    SystemView {
        name: name.to_string(),
        columns,
        rows: Vec::new(),
    }
}

// ── ROUTINES view ──

pub fn build_information_schema_routines_view(catalog: &Catalog) -> SystemView {
    let mut rows = Vec::new();
    for schema in catalog.list_databases_owned() {
        if is_system_schema(&schema) {
            continue;
        }
        if let Ok(procs) = catalog.list_procedures(&schema) {
            for proc in procs {
                let routine_type = if proc.is_function { "FUNCTION" } else { "PROCEDURE" };
                rows.push(vec![
                    proc.name.clone(),                // SPECIFIC_NAME
                    "def".to_string(),                // ROUTINE_CATALOG
                    schema.clone(),                   // ROUTINE_SCHEMA
                    proc.name.clone(),                // ROUTINE_NAME
                    routine_type.to_string(),         // ROUTINE_TYPE
                    if proc.is_function { proc.returns.clone() } else { String::new() }, // DATA_TYPE
                    String::new(),                    // CHARACTER_MAXIMUM_LENGTH
                    String::new(),                    // CHARACTER_OCTET_LENGTH
                    String::new(),                    // NUMERIC_PRECISION
                    String::new(),                    // NUMERIC_SCALE
                    String::new(),                    // DATETIME_PRECISION
                    String::new(),                    // CHARACTER_SET_NAME
                    String::new(),                    // COLLATION_NAME
                    if proc.is_function { proc.returns.clone() } else { String::new() }, // DTD_IDENTIFIER
                    "SQL".to_string(),                // ROUTINE_BODY
                    proc.body.clone(),                // ROUTINE_DEFINITION
                    String::new(),                    // EXTERNAL_NAME
                    "SQL".to_string(),                // EXTERNAL_LANGUAGE
                    "SQL".to_string(),                // PARAMETER_STYLE
                    "NO".to_string(),                 // IS_DETERMINISTIC
                    "CONTAINS SQL".to_string(),       // SQL_DATA_ACCESS
                    String::new(),                    // SQL_PATH
                    "DEFINER".to_string(),            // SECURITY_TYPE
                    String::new(),                    // CREATED
                    String::new(),                    // LAST_ALTERED
                    "STRICT_TRANS_TABLES".to_string(), // SQL_MODE
                    String::new(),                    // ROUTINE_COMMENT
                    proc.definer.clone(),             // DEFINER
                    "utf8mb4".to_string(),            // CHARACTER_SET_CLIENT
                    "utf8mb4_general_ci".to_string(), // COLLATION_CONNECTION
                    "utf8mb4_general_ci".to_string(), // DATABASE_COLLATION
                ]);
            }
        }
    }
    SystemView {
        name: INFORMATION_SCHEMA_ROUTINES_VIEW.to_string(),
        columns: vec![
            col_text("SPECIFIC_NAME"), col_text("ROUTINE_CATALOG"), col_text("ROUTINE_SCHEMA"),
            col_text("ROUTINE_NAME"), col_text("ROUTINE_TYPE"), col_text("DATA_TYPE"),
            col_text("CHARACTER_MAXIMUM_LENGTH"), col_text("CHARACTER_OCTET_LENGTH"),
            col_text("NUMERIC_PRECISION"), col_text("NUMERIC_SCALE"),
            col_text("DATETIME_PRECISION"), col_text("CHARACTER_SET_NAME"),
            col_text("COLLATION_NAME"), col_text("DTD_IDENTIFIER"),
            col_text("ROUTINE_BODY"), col_text("ROUTINE_DEFINITION"),
            col_text("EXTERNAL_NAME"), col_text("EXTERNAL_LANGUAGE"),
            col_text("PARAMETER_STYLE"), col_text("IS_DETERMINISTIC"),
            col_text("SQL_DATA_ACCESS"), col_text("SQL_PATH"),
            col_text("SECURITY_TYPE"), col_text("CREATED"), col_text("LAST_ALTERED"),
            col_text("SQL_MODE"), col_text("ROUTINE_COMMENT"), col_text("DEFINER"),
            col_text("CHARACTER_SET_CLIENT"), col_text("COLLATION_CONNECTION"),
            col_text("DATABASE_COLLATION"),
        ],
        rows,
    }
}

// ── PARAMETERS view ──

pub fn build_information_schema_parameters_view(catalog: &Catalog) -> SystemView {
    let mut rows: Vec<Vec<String>> = Vec::new();

    for schema in catalog.list_databases_owned() {
        if is_system_schema(&schema) {
            continue;
        }
        if let Ok(procs) = catalog.list_procedures(&schema) {
            for proc in procs {
                let routine_type = if proc.is_function {
                    "FUNCTION"
                } else {
                    "PROCEDURE"
                };

                if proc.is_function {
                    let returns = proc.returns.trim();
                    if !returns.is_empty() {
                        rows.push(vec![
                            "def".to_string(),
                            schema.clone(),
                            proc.name.clone(),
                            "0".to_string(),
                            String::new(),
                            String::new(),
                            parse_parameter_data_type(returns),
                            String::new(),
                            String::new(),
                            String::new(),
                            String::new(),
                            String::new(),
                            String::new(),
                            String::new(),
                            returns.to_string(),
                            routine_type.to_string(),
                        ]);
                    }
                }

                for (ordinal_position, (mode, name, dtd_identifier)) in
                    parse_routine_parameters(&proc.params).into_iter().enumerate()
                {
                    rows.push(vec![
                        "def".to_string(),
                        schema.clone(),
                        proc.name.clone(),
                        (ordinal_position + 1).to_string(),
                        mode,
                        name,
                        parse_parameter_data_type(&dtd_identifier),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        dtd_identifier,
                        routine_type.to_string(),
                    ]);
                }
            }
        }
    }

    SystemView {
        name: INFORMATION_SCHEMA_PARAMETERS_VIEW.to_string(),
        columns: information_schema_parameters_view_columns(),
        rows,
    }
}

fn parse_parameter_data_type(dtd_identifier: &str) -> String {
    dtd_identifier
        .trim()
        .split(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase()
}

fn parse_routine_parameters(params: &str) -> Vec<(String, String, String)> {
    params
        .split(',')
        .filter_map(|part| {
            let tokens: Vec<&str> = part.trim().split_whitespace().collect();
            if tokens.len() < 2 {
                return None;
            }

            let first_upper = tokens[0].to_ascii_uppercase();
            let (mode, name_index) = match first_upper.as_str() {
                "IN" | "OUT" | "INOUT" => (first_upper, 1usize),
                _ => ("IN".to_string(), 0usize),
            };

            if name_index >= tokens.len() {
                return None;
            }

            let name = tokens[name_index]
                .trim_matches('`')
                .trim_matches('"')
                .trim_matches('\'')
                .to_string();
            if name.is_empty() {
                return None;
            }

            let data_tokens = &tokens[name_index + 1..];
            if data_tokens.is_empty() {
                return None;
            }
            let dtd_identifier = data_tokens.join(" ");

            Some((mode, name, dtd_identifier))
        })
        .collect()
}

// ── EVENTS view ──

pub fn build_information_schema_events_view(catalog: &Catalog) -> SystemView {
    let mut rows = Vec::new();
    for schema in catalog.list_databases_owned() {
        if is_system_schema(&schema) {
            continue;
        }
        if let Ok(events) = catalog.list_events(&schema) {
            for event in events {
                let status = if event.enabled { "ENABLED" } else { "DISABLED" };
                rows.push(vec![
                    "def".to_string(),                // EVENT_CATALOG
                    schema.clone(),                   // EVENT_SCHEMA
                    event.name.clone(),               // EVENT_NAME
                    event.definer.clone(),            // DEFINER
                    String::new(),                    // TIME_ZONE
                    "SQL".to_string(),                // EVENT_BODY
                    event.body.clone(),               // EVENT_DEFINITION
                    "RECURRING".to_string(),          // EVENT_TYPE
                    String::new(),                    // EXECUTE_AT
                    String::new(),                    // INTERVAL_VALUE
                    String::new(),                    // INTERVAL_FIELD
                    "STRICT_TRANS_TABLES".to_string(), // SQL_MODE
                    String::new(),                    // STARTS
                    String::new(),                    // ENDS
                    status.to_string(),               // STATUS
                    "NOT PRESERVE".to_string(),        // ON_COMPLETION
                    String::new(),                    // CREATED
                    String::new(),                    // LAST_ALTERED
                    String::new(),                    // LAST_EXECUTED
                    String::new(),                    // EVENT_COMMENT
                    "0".to_string(),                  // ORIGINATOR
                    "utf8mb4".to_string(),            // CHARACTER_SET_CLIENT
                    "utf8mb4_general_ci".to_string(), // COLLATION_CONNECTION
                    "utf8mb4_general_ci".to_string(), // DATABASE_COLLATION
                ]);
            }
        }
    }
    SystemView {
        name: INFORMATION_SCHEMA_EVENTS_VIEW.to_string(),
        columns: vec![
            col_text("EVENT_CATALOG"), col_text("EVENT_SCHEMA"), col_text("EVENT_NAME"),
            col_text("DEFINER"), col_text("TIME_ZONE"), col_text("EVENT_BODY"),
            col_text("EVENT_DEFINITION"), col_text("EVENT_TYPE"), col_text("EXECUTE_AT"),
            col_text("INTERVAL_VALUE"), col_text("INTERVAL_FIELD"), col_text("SQL_MODE"),
            col_text("STARTS"), col_text("ENDS"), col_text("STATUS"),
            col_text("ON_COMPLETION"), col_text("CREATED"), col_text("LAST_ALTERED"),
            col_text("LAST_EXECUTED"), col_text("EVENT_COMMENT"),
            col_int("ORIGINATOR"),
            col_text("CHARACTER_SET_CLIENT"), col_text("COLLATION_CONNECTION"),
            col_text("DATABASE_COLLATION"),
        ],
        rows,
    }
}

// ── VIEWS view ──

pub fn build_information_schema_views_view(catalog: &Catalog) -> SystemView {
    let mut rows = Vec::new();
    for schema in catalog.list_databases_owned() {
        if is_system_schema(&schema) {
            continue;
        }
        for (view_name, view_def) in catalog.list_views(&schema) {
            rows.push(vec![
                "def".to_string(),                 // TABLE_CATALOG
                schema.clone(),                    // TABLE_SCHEMA
                view_name,                         // TABLE_NAME
                view_def,                          // VIEW_DEFINITION
                "NONE".to_string(),                // CHECK_OPTION
                "YES".to_string(),                 // IS_UPDATABLE
                "root@localhost".to_string(),      // DEFINER
                "DEFINER".to_string(),             // SECURITY_TYPE
                "utf8mb4".to_string(),             // CHARACTER_SET_CLIENT
                "utf8mb4_general_ci".to_string(),  // COLLATION_CONNECTION
            ]);
        }
    }
    SystemView {
        name: INFORMATION_SCHEMA_VIEWS_VIEW.to_string(),
        columns: vec![
            col_text("TABLE_CATALOG"), col_text("TABLE_SCHEMA"), col_text("TABLE_NAME"),
            col_text("VIEW_DEFINITION"), col_text("CHECK_OPTION"), col_text("IS_UPDATABLE"),
            col_text("DEFINER"), col_text("SECURITY_TYPE"),
            col_text("CHARACTER_SET_CLIENT"), col_text("COLLATION_CONNECTION"),
        ],
        rows,
    }
}

// ── KEY_COLUMN_USAGE view ──

pub fn build_information_schema_key_column_usage_view(catalog: &Catalog) -> Result<SystemView, ProtocolError> {
    let mut rows = Vec::new();
    for schema in catalog.list_databases_owned() {
        if is_system_schema(&schema) {
            continue;
        }
        let table_names = catalog.list_tables_owned(&schema).map_err(map_catalog_error)?;
        for table_name in table_names {
            let table = catalog.get_table(&schema, &table_name).map_err(map_catalog_error)?;
            for index in &table.indexes {
                for (seq, col_name) in index.columns.iter().enumerate() {
                    rows.push(vec![
                        "def".to_string(),
                        schema.clone(),
                        index.name.clone(),
                        "def".to_string(),
                        schema.clone(),
                        table_name.clone(),
                        col_name.clone(),
                        (seq + 1).to_string(),
                        String::new(),
                        String::new(),
                        String::new(),
                    ]);
                }
            }
        }
    }
    Ok(SystemView {
        name: INFORMATION_SCHEMA_KEY_COLUMN_USAGE_VIEW.to_string(),
        columns: vec![
            col_text("CONSTRAINT_CATALOG"), col_text("CONSTRAINT_SCHEMA"), col_text("CONSTRAINT_NAME"),
            col_text("TABLE_CATALOG"), col_text("TABLE_SCHEMA"), col_text("TABLE_NAME"),
            col_text("COLUMN_NAME"), col_int("ORDINAL_POSITION"),
            col_int("POSITION_IN_UNIQUE_CONSTRAINT"),
            col_text("REFERENCED_TABLE_SCHEMA"), col_text("REFERENCED_TABLE_NAME"),
        ],
        rows,
    })
}

// ── TABLE_CONSTRAINTS view ──

pub fn build_information_schema_table_constraints_view(catalog: &Catalog) -> Result<SystemView, ProtocolError> {
    let mut rows = Vec::new();
    for schema in catalog.list_databases_owned() {
        if is_system_schema(&schema) {
            continue;
        }
        let table_names = catalog.list_tables_owned(&schema).map_err(map_catalog_error)?;
        for table_name in table_names {
            let table = catalog.get_table(&schema, &table_name).map_err(map_catalog_error)?;
            for index in &table.indexes {
                let constraint_type = if index.name == "PRIMARY" {
                    "PRIMARY KEY"
                } else if index.unique {
                    "UNIQUE"
                } else {
                    continue; // Non-unique indexes are not constraints
                };
                rows.push(vec![
                    "def".to_string(),
                    schema.clone(),
                    index.name.clone(),
                    schema.clone(),
                    table_name.clone(),
                    constraint_type.to_string(),
                    "YES".to_string(),
                ]);
            }
        }
    }
    Ok(SystemView {
        name: INFORMATION_SCHEMA_TABLE_CONSTRAINTS_VIEW.to_string(),
        columns: vec![
            col_text("CONSTRAINT_CATALOG"), col_text("CONSTRAINT_SCHEMA"), col_text("CONSTRAINT_NAME"),
            col_text("TABLE_SCHEMA"), col_text("TABLE_NAME"), col_text("CONSTRAINT_TYPE"),
            col_text("ENFORCED"),
        ],
        rows,
    })
}

// ── CHARACTER_SETS view ──

fn build_character_sets_view() -> SystemView {
    SystemView {
        name: INFORMATION_SCHEMA_CHARACTER_SETS_VIEW.to_string(),
        columns: vec![
            col_text("CHARACTER_SET_NAME"), col_text("DEFAULT_COLLATE_NAME"),
            col_text("DESCRIPTION"), col_int("MAXLEN"),
        ],
        rows: vec![
            vec!["utf8mb4".to_string(), "utf8mb4_general_ci".to_string(), "UTF-8 Unicode".to_string(), "4".to_string()],
            vec!["utf8".to_string(), "utf8_general_ci".to_string(), "UTF-8 Unicode".to_string(), "3".to_string()],
            vec!["latin1".to_string(), "latin1_swedish_ci".to_string(), "cp1252 West European".to_string(), "1".to_string()],
        ],
    }
}

// ── COLLATIONS view ──

fn build_collations_view() -> SystemView {
    SystemView {
        name: INFORMATION_SCHEMA_COLLATIONS_VIEW.to_string(),
        columns: vec![
            col_text("COLLATION_NAME"), col_text("CHARACTER_SET_NAME"),
            col_int("ID"), col_text("IS_DEFAULT"), col_text("IS_COMPILED"), col_int("SORTLEN"),
        ],
        rows: vec![
            vec!["utf8mb4_general_ci".to_string(), "utf8mb4".to_string(), "45".to_string(), "Yes".to_string(), "Yes".to_string(), "1".to_string()],
            vec!["utf8_general_ci".to_string(), "utf8".to_string(), "33".to_string(), "Yes".to_string(), "Yes".to_string(), "1".to_string()],
            vec!["latin1_swedish_ci".to_string(), "latin1".to_string(), "8".to_string(), "Yes".to_string(), "Yes".to_string(), "1".to_string()],
        ],
    }
}

// ── COLLATION_CHARACTER_SET_APPLICABILITY view ──

fn build_collation_character_set_applicability_view() -> SystemView {
    SystemView {
        name: INFORMATION_SCHEMA_COLLATION_CHARACTER_SET_APPLICABILITY_VIEW.to_string(),
        columns: vec![
            col_text("COLLATION_NAME"), col_text("CHARACTER_SET_NAME"),
        ],
        rows: vec![
            vec!["utf8mb4_general_ci".to_string(), "utf8mb4".to_string()],
            vec!["utf8_general_ci".to_string(), "utf8".to_string()],
            vec!["latin1_swedish_ci".to_string(), "latin1".to_string()],
        ],
    }
}

// ── ENGINES view ──

fn build_engines_view() -> SystemView {
    SystemView {
        name: INFORMATION_SCHEMA_ENGINES_VIEW.to_string(),
        columns: vec![
            col_text("ENGINE"), col_text("SUPPORT"), col_text("COMMENT"),
            col_text("TRANSACTIONS"), col_text("XA"), col_text("SAVEPOINTS"),
        ],
        rows: vec![
            vec!["FYDB".to_string(), "DEFAULT".to_string(), "FYDB storage engine".to_string(), "YES".to_string(), "NO".to_string(), "YES".to_string()],
        ],
    }
}
