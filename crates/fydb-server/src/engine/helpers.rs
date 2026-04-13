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
use super::schema_views::{quote_identifier, is_system_schema};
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
    INFORMATION_SCHEMA_NAME, PERFORMANCE_SCHEMA_NAME,
    INFORMATION_SCHEMA_TABLES_VIEW, INFORMATION_SCHEMA_SCHEMATA_VIEW,
    INFORMATION_SCHEMA_COLUMNS_VIEW, INFORMATION_SCHEMA_STATISTICS_VIEW,
    PERFORMANCE_SCHEMA_GLOBAL_STATUS_VIEW, PERFORMANCE_SCHEMA_GLOBAL_VARIABLES_VIEW,
    PERFORMANCE_SCHEMA_HEALTH_VIEW, PERFORMANCE_SCHEMA_LOCKS_VIEW,
    PERFORMANCE_SCHEMA_PROCESSLIST_VIEW, PERFORMANCE_SCHEMA_TRANSACTIONS_VIEW,
    session_status_flags,
};

pub fn show_indexes_result_columns(schema: &str, table_name: &str) -> Vec<ColumnDefinition> {
    vec![
        ColumnDefinition::string(schema, table_name, "Table"),
        ColumnDefinition::int64(schema, table_name, "Non_unique"),
        ColumnDefinition::string(schema, table_name, "Key_name"),
        ColumnDefinition::int64(schema, table_name, "Seq_in_index"),

        ColumnDefinition::string(schema, table_name, "Column_name"),
        ColumnDefinition::string(schema, table_name, "Collation"),
        ColumnDefinition::int64(schema, table_name, "Cardinality"),
        ColumnDefinition::int64(schema, table_name, "Sub_part"),
        ColumnDefinition::string(schema, table_name, "Packed"),
        ColumnDefinition::string(schema, table_name, "Null"),
        ColumnDefinition::string(schema, table_name, "Index_type"),
        ColumnDefinition::string(schema, table_name, "Comment"),
        ColumnDefinition::string(schema, table_name, "Index_comment"),
    ]
}

pub fn require_current_schema(session: &SessionState) -> Result<String, ProtocolError> {
    session.current_schema.clone().ok_or_else(|| {
        ProtocolError::new(1046, SQLSTATE_NO_DATABASE, "No database selected")
    })
}

pub fn validate_savepoint_name(name: &str) -> Result<(), ProtocolError> {
    if name.trim().is_empty() {
        return Err(ProtocolError::new(
            1305,
            SQLSTATE_SAVEPOINT_ERROR,
            "SAVEPOINT name cannot be empty",
        ));
    }
    Ok(())
}

pub fn validate_index_name(name: &str) -> Result<(), ProtocolError> {
    if name.trim().is_empty() {
        return Err(ProtocolError::new(
            1280,
            SQLSTATE_GENERAL_ERROR,
            "Incorrect index name ''",
        ));
    }
    Ok(())
}

pub fn validate_primary_key_columns(
    state: &ServerState,
    session: &SessionState,
    schema: &str,
    table: &str,
    columns: &[String],
) -> Result<(), ProtocolError> {
    if columns.is_empty() {
        return Err(ProtocolError::new(
            1280,
            SQLSTATE_GENERAL_ERROR,
            "An index must reference at least 1 column",
        ));
    }

    let table = state.read_catalog(session, |catalog| {
        catalog.get_table(schema, table).map_err(map_catalog_error)
    })?;

    for column_name in columns {
        let column = table
            .columns
            .iter()
            .find(|column| column.name.eq_ignore_ascii_case(column_name))
            .ok_or_else(|| map_catalog_error(CatalogError::ColumnNotFound(column_name.clone())))?;
        if column.nullable {
            return Err(ProtocolError::new(
                1171,
                SQLSTATE_GENERAL_ERROR,
                format!(
                    "All parts of a PRIMARY KEY must be NOT NULL; column '{}' is nullable",
                    column_name
                ),
            ));
        }
    }

    Ok(())
}

pub fn savepoint_not_found_error(name: &str) -> ProtocolError {
    ProtocolError::new(
        1305,
        SQLSTATE_SAVEPOINT_ERROR,
        format!("SAVEPOINT '{}' does not exist", name),
    )
}

pub fn require_authenticated_user(session: &SessionState) -> Result<String, ProtocolError> {
    session.authenticated_user.clone().ok_or_else(|| {
        ProtocolError::new(1045, SQLSTATE_INSUFFICIENT_PRIVILEGE, "Access denied")
    })
}

pub fn resolve_target_username(
    _state: &ServerState,
    session: &SessionState,
    username: Option<&str>,
) -> Result<String, ProtocolError> {
    match username {
        Some(username) => Ok(username.to_string()),
        None => require_authenticated_user(session),
    }
}

pub fn require_superuser(
    state: &ServerState,
    session: &SessionState,
) -> Result<String, ProtocolError> {
    let current_user = require_authenticated_user(session)?;
    let account = state.read_catalog(session, |catalog| {
        catalog.get_user(&current_user).map_err(map_catalog_error)
    })?;
    if !account.superuser {
        return Err(ProtocolError::new(
            1227,
            SQLSTATE_INSUFFICIENT_PRIVILEGE,
            "Access denied; requires SUPER privilege",
        ));
    }
    Ok(account.username)
}

pub fn require_user_admin_or_self(
    state: &ServerState,
    session: &SessionState,
    target_username: &str,
) -> Result<(), ProtocolError> {
    let current_user = require_authenticated_user(session)?;
    if current_user.eq_ignore_ascii_case(target_username) {
        return Ok(());
    }
    require_superuser(state, session).map(|_| ())
}

pub fn check_privilege(
    state: &ServerState,
    session: &SessionState,
    privilege: Privilege,
    database: &str,
    table: &str,
) -> Result<(), ProtocolError> {
    let current_user = require_authenticated_user(session)?;
    let account = state.read_catalog(session, |catalog| {
        catalog.get_user(&current_user).map_err(map_catalog_error)
    })?;
    if account.superuser {
        return Ok(());
    }
    if state.read_catalog(session, |catalog| {
        Ok(catalog.has_privilege(&current_user, privilege, Some(database), Some(table)))
    })? {
        return Ok(());
    }
    Err(ProtocolError::new(
        1142,
        SQLSTATE_INSUFFICIENT_PRIVILEGE,
        format!(
            "{} command denied to user '{}' for table '{}'",
            privilege.as_sql(),
            current_user,
            table,
        ),
    ))
}

pub fn validate_username(username: &str) -> Result<(), ProtocolError> {
    if username.trim().is_empty() {
        return Err(ProtocolError::new(
            1396,
            SQLSTATE_GENERAL_ERROR,
            "User name cannot be empty",
        ));
    }
    Ok(())
}

pub fn resolve_object_name(
    session: &SessionState,
    object_name: &ObjectName,
) -> Result<(String, String), ProtocolError> {
    let schema = if let Some(schema) = &object_name.schema {
        schema.clone()
    } else {
        require_current_schema(session)?
    };

    if object_name.name.is_empty() {
        return Err(ProtocolError::new(
            1103,
            SQLSTATE_GENERAL_ERROR,
            "Incorrect table name ''",
        ));
    }

    Ok((schema, object_name.name.clone()))
}

pub fn column_to_result_column(schema: &str, table: &str, column: &ColumnCatalog) -> ColumnDefinition {
    let col_type = match column.data_type.to_ascii_uppercase().as_str() {
        "INT" | "INTEGER" | "BIGINT" => column_type::LONG_LONG,
        _ => column_type::VAR_STRING,
    };
    let mut flags: u16 = 0;
    if !column.nullable {
        flags |= column_flags::NOT_NULL;
    }
    if col_type == column_type::LONG_LONG {
        flags |= column_flags::NUM_FLAG;
    }
    if column.auto_increment {
        flags |= column_flags::AUTO_INCREMENT;
    }
    ColumnDefinition {
        schema: schema.to_string(),
        table: table.to_string(),
        name: column.name.clone(),
        column_type: col_type,
        column_length: match col_type {
            column_type::LONG_LONG => 20,
            _ => 1024,
        },
        flags,
        decimals: 0,
        character_set: 45,
    }
}

/// Apply PRI_KEY / UNIQUE_KEY / MULTIPLE_KEY flags to each column in a resultset
/// based on the table's index catalog. Call this after building a SELECT resultset
/// for a real (non-virtual) table so that GUI clients can detect the primary key.
pub fn apply_table_column_flags(columns: &mut Vec<ColumnDefinition>, indexes: &[IndexCatalog]) {
    for col_def in columns.iter_mut() {
        // Preserve existing flags (NOT_NULL, NUM_FLAG, AUTO_INCREMENT) and OR in key flags.
        for idx in indexes {
            if idx.name == "PRIMARY" && idx.columns.first().is_some_and(|c| c.eq_ignore_ascii_case(&col_def.name)) {
                col_def.flags |= column_flags::PRI_KEY;
                col_def.flags |= column_flags::NOT_NULL; // PK columns are always NOT NULL
                break;
            }
        }
        if col_def.flags & column_flags::PRI_KEY == 0 {
            for idx in indexes {
                if idx.name != "PRIMARY" && idx.unique && idx.columns.first().is_some_and(|c| c.eq_ignore_ascii_case(&col_def.name)) {
                    col_def.flags |= column_flags::UNIQUE_KEY;
                    break;
                }
            }
        }
        if col_def.flags & (column_flags::PRI_KEY | column_flags::UNIQUE_KEY) == 0 {
            for idx in indexes {
                if !idx.unique && idx.columns.iter().any(|c| c.eq_ignore_ascii_case(&col_def.name)) {
                    col_def.flags |= column_flags::MULTIPLE_KEY;
                    break;
                }
            }
        }
    }
}

pub fn assignment_to_storage(assignment: &Assignment) -> RowUpdate {
    RowUpdate {
        column: assignment.column.clone(),
        value: assignment.value.clone(),
    }
}

pub fn predicate_to_storage(predicate: &Predicate) -> RowPredicate {
    RowPredicate {
        column: predicate.column.clone(),
        operator: map_predicate_operator(predicate.operator),
        value: predicate.value.clone(),
    }
}

pub fn predicates_to_storage(predicates: &[Predicate]) -> Vec<RowPredicate> {
    predicates.iter().map(predicate_to_storage).collect()
}

pub fn map_predicate_operator(operator: SqlPredicateOperator) -> StoragePredicateOperator {
    match operator {
        SqlPredicateOperator::Eq => StoragePredicateOperator::Eq,
        SqlPredicateOperator::NotEq => StoragePredicateOperator::NotEq,
        SqlPredicateOperator::Lt => StoragePredicateOperator::Lt,
        SqlPredicateOperator::Lte => StoragePredicateOperator::Lte,
        SqlPredicateOperator::Gt => StoragePredicateOperator::Gt,
        SqlPredicateOperator::Gte => StoragePredicateOperator::Gte,
        SqlPredicateOperator::Like => StoragePredicateOperator::Like,
        SqlPredicateOperator::NotLike => StoragePredicateOperator::NotLike,
        SqlPredicateOperator::IsNull => StoragePredicateOperator::IsNull,
        SqlPredicateOperator::IsNotNull => StoragePredicateOperator::IsNotNull,
    }
}

pub fn merge_lock_request(requests: &mut BTreeMap<String, LockMode>, key: String, mode: LockMode) {
    match requests.get(&key).copied() {
        Some(LockMode::Exclusive) => {}
        Some(existing_mode) if existing_mode == mode => {}
        Some(LockMode::Shared) if mode == LockMode::Exclusive => {
            requests.insert(key, LockMode::Exclusive);
        }
        None => {
            requests.insert(key, mode);
        }
        Some(LockMode::Shared) => {}
    }
}

pub fn table_lock_key(schema: &str, table: &str) -> String {
    format!(
        "table:{}.{}",
        schema.to_ascii_lowercase(),
        table.to_ascii_lowercase()
    )
}

pub fn row_lock_key(schema: &str, table: &str, row_id: u64) -> String {
    format!(
        "row:{}.{}:{}",
        schema.to_ascii_lowercase(),
        table.to_ascii_lowercase(),
        row_id
    )
}

pub fn conflicting_owners(
    lock: Option<&ResourceLock>,
    request: &LockRequest,
    session_id: u64,
) -> Vec<u64> {
    let Some(lock) = lock else {
        return Vec::new();
    };
    let mut owners = BTreeSet::new();
    match request.mode {
        LockMode::Shared => {
            if let Some(owner) = lock.exclusive_owner.filter(|owner| *owner != session_id) {
                owners.insert(owner);
            }
        }
        LockMode::Exclusive => {
            if let Some(owner) = lock.exclusive_owner.filter(|owner| *owner != session_id) {
                owners.insert(owner);
            }
            owners.extend(
                lock.shared_owners
                    .iter()
                    .copied()
                    .filter(|owner| *owner != session_id),
            );
        }
    }
    owners.into_iter().collect()
}

pub fn apply_lock_request(lock: &mut ResourceLock, mode: LockMode, session_id: u64) -> bool {
    match mode {
        LockMode::Shared => {
            if lock.exclusive_owner == Some(session_id) {
                return false;
            }
            lock.shared_owners.insert(session_id)
        }
        LockMode::Exclusive => {
            if lock.exclusive_owner == Some(session_id) {
                return false;
            }
            if lock.shared_owners.len() == 1 && lock.shared_owners.contains(&session_id) {
                lock.shared_owners.remove(&session_id);
            }
            lock.exclusive_owner = Some(session_id);
            true
        }
    }
}

pub fn lock_conflict_error(lock_key: &str) -> ProtocolError {
    ProtocolError::new(
        1205,
        SQLSTATE_LOCK_WAIT_TIMEOUT,
        format!(
            "Lock wait timeout exceeded for resource '{}'; try restarting transaction",
            lock_key
        ),
    )
}

pub fn deadlock_error() -> ProtocolError {
    ProtocolError::new(
        1213,
        SQLSTATE_SERIALIZATION_FAILURE,
        "Deadlock found when trying to get lock; try restarting transaction",
    )
}

pub fn wait_graph_has_path(
    graph: &HashMap<u64, BTreeSet<u64>>,
    start: u64,
    target: u64,
) -> bool {
    let mut stack = vec![start];
    let mut visited = BTreeSet::new();

    while let Some(node) = stack.pop() {
        if !visited.insert(node) {
            continue;
        }
        if node == target {
            return true;
        }
        if let Some(next_nodes) = graph.get(&node) {
            stack.extend(next_nodes.iter().copied());
        }
    }

    false
}

pub fn map_isolation_level(level: IsolationLevelSpec) -> IsolationLevel {
    match level {
        IsolationLevelSpec::ReadCommitted => IsolationLevel::ReadCommitted,
        IsolationLevelSpec::RepeatableRead => IsolationLevel::RepeatableRead,
    }
}

pub fn map_catalog_error(error: CatalogError) -> ProtocolError {
    match error {
        CatalogError::DatabaseNotFound(name) => ProtocolError::new(
            1049,
            SQLSTATE_UNKNOWN_DATABASE,
            format!("Unknown database '{}'", name),
        ),
        CatalogError::DatabaseExists(name) => ProtocolError::new(
            1007,
            SQLSTATE_GENERAL_ERROR,
            format!("Can't create database '{}'; database exists", name),
        ),
        CatalogError::TableExists(name) => ProtocolError::new(
            1050,
            SQLSTATE_TABLE_EXISTS,
            format!("Table '{}' already exists", name),
        ),
        CatalogError::TableNotFound(name) => ProtocolError::new(
            1146,
            SQLSTATE_TABLE_NOT_FOUND,
            format!("Table '{}' doesn't exist", name),
        ),
        CatalogError::ColumnExists(name) => ProtocolError::new(
            1060,
            SQLSTATE_GENERAL_ERROR,
            format!("Duplicate column name '{}'", name),
        ),
        CatalogError::ColumnNotFound(name) => ProtocolError::new(
            1054,
            SQLSTATE_UNKNOWN_COLUMN,
            format!("Unknown column '{}'", name),
        ),
        CatalogError::IndexExists(name) => ProtocolError::new(
            1061,
            SQLSTATE_GENERAL_ERROR,
            format!("Duplicate key name '{}'", name),
        ),
        CatalogError::IndexNotFound(name) => ProtocolError::new(
            1091,
            SQLSTATE_GENERAL_ERROR,
            format!("Can't DROP index '{}'; check that it exists", name),
        ),
        CatalogError::UniqueIndexViolation(name) => ProtocolError::new(
            1062,
            SQLSTATE_INTEGRITY_CONSTRAINT_VIOLATION,
            format!("Duplicate entry violates unique index '{}'", name),
        ),
        CatalogError::ColumnCountMismatch { expected, actual } => ProtocolError::new(
            1136,
            SQLSTATE_COLUMN_COUNT_MISMATCH,
            format!("Column count mismatch: expected {expected}, got {actual}"),
        ),
        CatalogError::UserExists(name) => ProtocolError::new(
            1396,
            SQLSTATE_GENERAL_ERROR,
            format!("Operation CREATE USER failed for '{}'", name),
        ),
        CatalogError::UserNotFound(name) => ProtocolError::new(
            1396,
            SQLSTATE_GENERAL_ERROR,
            format!("Operation failed for user '{}'", name),
        ),
        CatalogError::InvalidAlter(message) => {
            ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, message)
        }
        CatalogError::ProcedureExists(name) => ProtocolError::new(
            1304,
            "42000",
            format!("PROCEDURE '{}' already exists", name),
        ),
        CatalogError::ProcedureNotFound(name) => ProtocolError::new(
            1305,
            "42000",
            format!("PROCEDURE '{}' does not exist", name),
        ),
        CatalogError::TriggerExists(name) => ProtocolError::new(
            1359,
            "HY000",
            format!("Trigger already exists: '{}'", name),
        ),
        CatalogError::TriggerNotFound(name) => ProtocolError::new(
            1360,
            "HY000",
            format!("Trigger '{}' does not exist", name),
        ),
        CatalogError::EventExists(name) => ProtocolError::new(
            1537,
            "HY000",
            format!("Event '{}' already exists", name),
        ),
        CatalogError::EventNotFound(name) => ProtocolError::new(
            1539,
            "HY000",
            format!("Event '{}' does not exist", name),
        ),
    }
}

pub fn format_index_definition(index: &IndexCatalog) -> String {
    let column_list = index
        .columns
        .iter()
        .map(|column| quote_identifier(column))
        .collect::<Vec<_>>()
        .join(", ");
    if index.name.eq_ignore_ascii_case("PRIMARY") {
        return format!("PRIMARY KEY ({column_list})");
    }
    let index_kind = if index.unique { "UNIQUE KEY" } else { "KEY" };
    format!(
        "{} {} ({})",
        index_kind,
        quote_identifier(&index.name),
        column_list
    )
}

pub fn build_insert_values(
    columns: &[ColumnCatalog],
    insert_columns: Option<&[String]>,
    insert_values: &[String],
) -> Result<Vec<String>, ProtocolError> {
    let Some(insert_columns) = insert_columns else {
        if columns.len() != insert_values.len() {
            return Err(map_catalog_error(CatalogError::ColumnCountMismatch {
                expected: columns.len(),
                actual: insert_values.len(),
            }));
        }
        let values = insert_values.to_vec();
        validate_column_values(columns, &values)?;
        return Ok(values);
    };

    if insert_columns.len() != insert_values.len() {
        return Err(map_catalog_error(CatalogError::ColumnCountMismatch {
            expected: insert_columns.len(),
            actual: insert_values.len(),
        }));
    }

    let mut resolved = vec![fydb_storage::NULL_SENTINEL.to_string(); columns.len()];
    let mut assigned = vec![false; columns.len()];

    for (column_name, value) in insert_columns.iter().zip(insert_values.iter()) {
        let Some(column_index) = columns
            .iter()
            .position(|column| column.name.eq_ignore_ascii_case(column_name))
        else {
            return Err(ProtocolError::new(
                1054,
                SQLSTATE_GENERAL_ERROR,
                format!("Unknown column '{}' in 'field list'", column_name),
            ));
        };

        if assigned[column_index] {
            return Err(ProtocolError::new(
                1110,
                SQLSTATE_GENERAL_ERROR,
                format!("Column '{}' specified twice", column_name),
            ));
        }

        resolved[column_index] = value.clone();
        assigned[column_index] = true;
    }

    for (column_index, column) in columns.iter().enumerate() {
        if assigned[column_index] {
            continue;
        }
        if let Some(default_value) = &column.default_value {
            resolved[column_index] = default_value.clone();
            continue;
        }
        if column.nullable {
            resolved[column_index] = fydb_storage::NULL_SENTINEL.to_string();
            continue;
        }
        // AUTO_INCREMENT columns get a placeholder; the engine will fill in the actual value
        if column.auto_increment {
            resolved[column_index] = fydb_storage::NULL_SENTINEL.to_string();
            continue;
        }
        return Err(ProtocolError::new(
            1364,
            SQLSTATE_GENERAL_ERROR,
            format!("Field '{}' doesn't have a default value", column.name),
        ));
    }

    validate_column_values(columns, &resolved)?;
    Ok(resolved)
}

/// Validate that each value in `values` is compatible with the corresponding column type.
fn validate_column_values(columns: &[ColumnCatalog], values: &[String]) -> Result<(), ProtocolError> {
    for (column, value) in columns.iter().zip(values.iter()) {
        if value == fydb_storage::NULL_SENTINEL {
            // NULL sentinel — allowed for nullable; auto-increment fills in later
            continue;
        }
        let full_type = column.data_type.to_ascii_uppercase();
        // Strip length modifiers for base type matching, e.g. "INT(11)" → "INT"
        let dt = full_type.split('(').next().unwrap_or(&full_type).trim();
        match dt {
            "TINYINT" => {
                match value.parse::<i64>() {
                    Ok(v) if !(-128..=127).contains(&v) && !(0..=255).contains(&v) => {
                        return Err(ProtocolError::new(1264, "22003",
                            format!("Out of range value for column '{}': '{}'", column.name, value)));
                    }
                    Err(_) => {
                        return Err(ProtocolError::new(1366, "HY000",
                            format!("Incorrect integer value: '{}' for column '{}'", value, column.name)));
                    }
                    _ => {}
                }
            }
            "SMALLINT" => {
                match value.parse::<i64>() {
                    Ok(v) if !(-32768..=32767).contains(&v) && !(0..=65535).contains(&v) => {
                        return Err(ProtocolError::new(1264, "22003",
                            format!("Out of range value for column '{}': '{}'", column.name, value)));
                    }
                    Err(_) => {
                        return Err(ProtocolError::new(1366, "HY000",
                            format!("Incorrect integer value: '{}' for column '{}'", value, column.name)));
                    }
                    _ => {}
                }
            }
            "MEDIUMINT" => {
                match value.parse::<i64>() {
                    Ok(v) if !(-8388608..=8388607).contains(&v) && !(0..=16777215).contains(&v) => {
                        return Err(ProtocolError::new(1264, "22003",
                            format!("Out of range value for column '{}': '{}'", column.name, value)));
                    }
                    Err(_) => {
                        return Err(ProtocolError::new(1366, "HY000",
                            format!("Incorrect integer value: '{}' for column '{}'", value, column.name)));
                    }
                    _ => {}
                }
            }
            "INT" | "INTEGER" => {
                match value.parse::<i64>() {
                    Ok(v) if !(-2147483648..=2147483647).contains(&v) && !(0..=4294967295_i64).contains(&v) => {
                        return Err(ProtocolError::new(1264, "22003",
                            format!("Out of range value for column '{}': '{}'", column.name, value)));
                    }
                    Err(_) => {
                        return Err(ProtocolError::new(1366, "HY000",
                            format!("Incorrect integer value: '{}' for column '{}'", value, column.name)));
                    }
                    _ => {}
                }
            }
            "BIGINT" => {
                if value.parse::<i64>().is_err() && value.parse::<u64>().is_err() {
                    return Err(ProtocolError::new(1366, "HY000",
                        format!("Incorrect integer value: '{}' for column '{}'", value, column.name)));
                }
            }
            "DECIMAL" | "NUMERIC" => {
                if value.parse::<f64>().is_err() {
                    return Err(ProtocolError::new(
                        1366,
                        "HY000",
                        format!(
                            "Incorrect numeric value: '{}' for column '{}'",
                            value, column.name
                        ),
                    ));
                }
                // Validate precision and scale from DECIMAL(P,S)
                if let Some(ps_str) = full_type
                    .split('(')
                    .nth(1)
                    .and_then(|s| s.split(')').next())
                {
                    let parts: Vec<&str> = ps_str.split(',').collect();
                    if let (Some(Ok(precision)), Some(Ok(scale))) = (
                        parts.first().map(|s| s.trim().parse::<usize>()),
                        parts.get(1).map(|s| s.trim().parse::<usize>()),
                    ) {
                        // Strip optional sign
                        let num_str = value.trim_start_matches('-').trim_start_matches('+');
                        let (int_str, frac_str) = if let Some(dot) = num_str.find('.') {
                            (&num_str[..dot], &num_str[dot + 1..])
                        } else {
                            (num_str, "")
                        };
                        // Check scale: fractional digits must not exceed S
                        if frac_str.len() > scale {
                            return Err(ProtocolError::new(
                                1264,
                                "22003",
                                format!(
                                    "Out of range value for column '{}': '{}' exceeds scale {}",
                                    column.name, value, scale
                                ),
                            ));
                        }
                        // Check integer part: digits before decimal must not exceed P - S
                        let max_integer_digits = precision.saturating_sub(scale);
                        let significant_int = int_str.trim_start_matches('0');
                        if significant_int.len() > max_integer_digits {
                            return Err(ProtocolError::new(
                                1264,
                                "22003",
                                format!(
                                    "Out of range value for column '{}': '{}' exceeds precision {}",
                                    column.name, value, precision
                                ),
                            ));
                        }
                    }
                }
            }
            "FLOAT" | "DOUBLE" | "REAL" => {
                if value.parse::<f64>().is_err() {
                    return Err(ProtocolError::new(
                        1366,
                        "HY000",
                        format!(
                            "Incorrect numeric value: '{}' for column '{}'",
                            value, column.name
                        ),
                    ));
                }
            }
            "VARCHAR" | "CHAR" => {
                if let Some(len_str) = full_type.split('(').nth(1).and_then(|s| s.split(')').next()) {
                    if let Ok(max_len) = len_str.trim().parse::<usize>() {
                        let char_count = value.chars().count();
                        if char_count > max_len {
                            return Err(ProtocolError::new(
                                1406,
                                "22001",
                                format!(
                                    "Data too long for column '{}' at row 1 (max length: {}, got: {})",
                                    column.name, max_len, char_count
                                ),
                            ));
                        }
                    }
                }
            }
            "BINARY" | "VARBINARY" => {
                if let Some(len_str) = full_type.split('(').nth(1).and_then(|s| s.split(')').next()) {
                    if let Ok(max_len) = len_str.trim().parse::<usize>() {
                        if value.len() > max_len {
                            return Err(ProtocolError::new(
                                1406,
                                "22001",
                                format!(
                                    "Data too long for column '{}' at row 1 (max length: {})",
                                    column.name, max_len
                                ),
                            ));
                        }
                    }
                }
            }
            _ => {} // TEXT, DATE, etc. — no length validation
        }
    }
    Ok(())
}

/// Validate UPDATE SET assignments against column type constraints.
pub fn validate_update_assignments(
    columns: &[ColumnCatalog],
    assignments: &[Assignment],
) -> Result<(), ProtocolError> {
    for assignment in assignments {
        let col_name = assignment.column.split('.').last().unwrap_or(&assignment.column);
        if let Some(column) = columns.iter().find(|c| c.name.eq_ignore_ascii_case(col_name)) {
            let value = &assignment.value;
            // Skip NULL, empty, expressions, function calls, and column references
            if value == fydb_storage::NULL_SENTINEL
                || value.eq_ignore_ascii_case("NULL")
                || value.contains('+') || (value.contains('-') && !value.starts_with('-'))
                || value.contains('(')
                || value.contains('*') || value.contains('/')
                || columns.iter().any(|c| c.name.eq_ignore_ascii_case(value))
            {
                continue;
            }
            validate_column_values(std::slice::from_ref(column), std::slice::from_ref(value))?;
        }
    }
    Ok(())
}

pub fn show_index_rows(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    indexes: &[IndexCatalog],
    rows: &[Row],
) -> Vec<Vec<String>> {
    if is_system_schema(schema) {
        return Vec::new();
    }

    statistics_rows(schema, table_name, columns, indexes, rows)
        .into_iter()
        .map(|row| row.into_iter().skip(1).collect())
        .collect()
}

pub fn statistics_rows(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    indexes: &[IndexCatalog],
    rows: &[Row],
) -> Vec<Vec<String>> {
    let mut result = Vec::new();
    let live_rows = rows.iter().filter(|row| row.is_live()).cloned().collect::<Vec<_>>();
    for index in indexes {
        for (position, column_name) in index.columns.iter().enumerate() {
            let cardinality =
                calculate_index_cardinality(columns, &live_rows, index, position + 1).to_string();
            result.push(vec![
                schema.to_string(),
                table_name.to_string(),
                if index.unique { "0" } else { "1" }.to_string(),
                index.name.clone(),
                (position + 1).to_string(),
                column_name.clone(),
                "A".to_string(),
                cardinality,
                String::new(),
                String::new(),
                column_nullable_label(columns, column_name),
                "BTREE".to_string(),
                String::new(),
                String::new(),
            ]);
        }
    }
    result
}

pub fn count_live_rows(rows: &[Row]) -> usize {
    rows.iter().filter(|row| row.is_live()).count()
}

/// Compute the next AUTO_INCREMENT value for a table.
/// Returns `Some(next_value)` if the table has an auto_increment column, `None` otherwise.
pub fn compute_next_auto_increment(table: &TableCatalog) -> Option<u64> {
    let (col_idx, _) = table
        .columns
        .iter()
        .enumerate()
        .find(|(_, c)| c.auto_increment)?;
    let max_val = table
        .rows
        .iter()
        .filter(|row| row.is_live())
        .filter_map(|row| row.values.get(col_idx))
        .filter_map(|v| v.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    Some(max_val.saturating_add(1))
}

pub fn calculate_index_cardinality(
    columns: &[ColumnCatalog],
    rows: &[Row],
    index: &IndexCatalog,
    prefix_len: usize,
) -> usize {
    if prefix_len == 0 || prefix_len > index.columns.len() {
        return 0;
    }

    let Some(column_positions) = index
        .columns
        .iter()
        .take(prefix_len)
        .map(|column_name| {
            columns
                .iter()
                .position(|column| column.name.eq_ignore_ascii_case(column_name))
        })
        .collect::<Option<Vec<_>>>()
    else {
        return 0;
    };

    let mut distinct = BTreeSet::new();
    for row in rows {
        distinct.insert(encode_index_values(
            column_positions
                .iter()
                .filter_map(|position| row.values.get(*position).map(String::as_str)),
        ));
    }
    distinct.len()
}

pub fn column_nullable_label(
    columns: &[ColumnCatalog],
    column_name: &str,
) -> String {
    columns
        .iter()
        .find(|column| column.name.eq_ignore_ascii_case(column_name))
        .map(|column| {
            if column.nullable {
                "YES".to_string()
            } else {
                String::new()
            }
        })
        .unwrap_or_default()
}

pub fn encode_index_values<'a>(values: impl IntoIterator<Item = &'a str>) -> String {
    values
        .into_iter()
        .map(|value| format!("{}:{}", value.len(), value))
        .collect::<Vec<_>>()
        .join("|")
}

pub fn parse_privilege_name(name: &str) -> Result<Privilege, ProtocolError> {
    match name.to_ascii_uppercase().as_str() {
        "SELECT" => Ok(Privilege::Select),
        "INSERT" => Ok(Privilege::Insert),
        "UPDATE" => Ok(Privilege::Update),
        "DELETE" => Ok(Privilege::Delete),
        "CREATE" => Ok(Privilege::Create),
        "DROP" => Ok(Privilege::Drop),
        "ALTER" => Ok(Privilege::Alter),
        "INDEX" => Ok(Privilege::Index),
        "SUPER" => Ok(Privilege::Super),
        "ALL" | "ALL PRIVILEGES" => Ok(Privilege::All),
        _ => Err(ProtocolError::new(
            1221,
            SQLSTATE_GENERAL_ERROR,
            format!("unknown privilege type '{}'", name),
        )),
    }
}

pub fn format_privilege_scope(database: Option<&str>, table: Option<&str>) -> String {
    match (database, table) {
        (Some(db), Some(tbl)) => format!("`{}`.`{}`", db, tbl),
        (Some(db), None) => format!("`{}`.*", db),
        _ => "*.*".to_string(),
    }
}

/// Produce a human-readable summary of a mutation batch for the binlog.
pub fn summarize_mutations(mutations: &[Mutation]) -> String {
    if mutations.is_empty() {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::with_capacity(mutations.len().min(8));
    for m in mutations.iter().take(8) {
        let s = match m {
            Mutation::InsertRow { schema, table, .. } => format!("INSERT {}.{}", schema, table),
            Mutation::DeleteRows { schema, table, .. } => format!("DELETE {}.{}", schema, table),
            Mutation::UpdateRows { schema, table, .. } => format!("UPDATE {}.{}", schema, table),
            Mutation::CreateTable { schema, table, .. } => format!("CREATE TABLE {}.{}", schema, table),
            Mutation::DropTable { schema, table } => format!("DROP TABLE {}.{}", schema, table),
            Mutation::CreateIndex { schema, table, index_name, .. } => format!("CREATE INDEX {}.{}.{}", schema, table, index_name),
            Mutation::DropIndex { schema, table, index_name } => format!("DROP INDEX {}.{}.{}", schema, table, index_name),
            Mutation::AlterTableAddColumn { schema, table, .. } => format!("ADD COLUMN {}.{}", schema, table),
            Mutation::CreateDatabase { name } => format!("CREATE DATABASE {}", name),
            Mutation::DropDatabase { name } => format!("DROP DATABASE {}", name),
            Mutation::CreateUser { username, .. } => format!("CREATE USER {}", username),
            Mutation::DropUser { username } => format!("DROP USER {}", username),
            _ => format!("MUTATION({})", std::any::type_name::<Mutation>()),
        };
        parts.push(s);
    }
    if mutations.len() > 8 {
        parts.push(format!("... ({} total)", mutations.len()));
    }
    parts.join("; ")
}

