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
use fydb_protocol::{ColumnDefinition, OkPacket, StatusFlags, TextResultset, column_type};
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
    INFORMATION_SCHEMA_NAME, PERFORMANCE_SCHEMA_NAME,
    INFORMATION_SCHEMA_TABLES_VIEW, INFORMATION_SCHEMA_SCHEMATA_VIEW,
    INFORMATION_SCHEMA_COLUMNS_VIEW, INFORMATION_SCHEMA_STATISTICS_VIEW,
    PERFORMANCE_SCHEMA_GLOBAL_STATUS_VIEW, PERFORMANCE_SCHEMA_GLOBAL_VARIABLES_VIEW,
    PERFORMANCE_SCHEMA_HEALTH_VIEW, PERFORMANCE_SCHEMA_LOCKS_VIEW,
    PERFORMANCE_SCHEMA_PROCESSLIST_VIEW, PERFORMANCE_SCHEMA_TRANSACTIONS_VIEW,
    session_status_flags,
};
use super::helpers::map_catalog_error;
use super::runtime_views::text_like_matches;

pub fn show_engine_status_resultset(state: &ServerState) -> TextResultset {
    let active_transactions = state.transaction_contexts.read().len();
    let write_locks = state.write_locks.lock().len();
    let live_sessions = state.live_sessions.read().len();
    let catalog_version = state.catalog_version.load(Ordering::SeqCst);
    let last_committed = state.last_committed_transaction_id.load(Ordering::SeqCst);
    let last_checkpoint = state.last_checkpoint_transaction_id.load(Ordering::SeqCst);
    let uncheckpointed = state.uncheckpointed_commits.load(Ordering::SeqCst);
    let log_epoch = state.log_epoch.load(Ordering::SeqCst);

    let status = format!(
        "=====================================\n\
         FYDB ENGINE STATUS\n\
         =====================================\n\
         Catalog version: {}\n\
         Log epoch: {}\n\
         Last committed transaction: {}\n\
         Last checkpoint transaction: {}\n\
         Uncheckpointed commits: {}\n\
         Active transactions: {}\n\
         Write locks: {}\n\
         Live sessions: {}\n\
         =====================================",
        catalog_version,
        log_epoch,
        last_committed,
        last_checkpoint,
        uncheckpointed,
        active_transactions,
        write_locks,
        live_sessions,
    );

    TextResultset {
        columns: vec![
            ColumnDefinition::string("", "", "Type"),
            ColumnDefinition::string("", "", "Name"),
            ColumnDefinition::string("", "", "Status"),
        ],
        rows: vec![vec![
            Some("FYDB".to_string()),
            Some("".to_string()),
            Some(status),
        ]],
    }
}

/// Resolve a single system variable by name.
pub fn resolve_system_variable(state: &ServerState, session: &SessionState, name: &str) -> String {
    match name {
        "version" => "5.7.0-fydb-0.1".to_string(),
        "version_comment" => "FYDB MySQL-compatible database".to_string(),
        "version_compile_os" => std::env::consts::OS.to_string(),
        "version_compile_machine" => std::env::consts::ARCH.to_string(),
        "tx_isolation" | "transaction_isolation" => session.isolation_level.as_mysql_name().to_string(),
        "autocommit" => if session.autocommit { "ON" } else { "OFF" }.to_string(),
        "character_set_client" | "character_set_connection" | "character_set_database"
        | "character_set_results" | "character_set_server" | "character_set_filesystem" => "utf8mb4".to_string(),
        "collation_connection" | "collation_database" | "collation_server" => "utf8mb4_general_ci".to_string(),
        "max_allowed_packet" => "67108864".to_string(), // 64 MB
        "max_connections" => state.max_connections().to_string(),
        "net_buffer_length" => "16384".to_string(),
        "net_read_timeout" | "net_write_timeout" => "30".to_string(),
        "wait_timeout" => "28800".to_string(),
        "interactive_timeout" => "28800".to_string(),
        "connect_timeout" => "10".to_string(),
        "lower_case_table_names" => if cfg!(target_os = "macos") || cfg!(target_os = "windows") { "1" } else { "0" }.to_string(),
        "sql_mode" => "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION".to_string(),
        "sql_auto_is_null" => "0".to_string(),
        "sql_safe_updates" => "0".to_string(),
        "foreign_key_checks" => "1".to_string(),
        "unique_checks" => "1".to_string(),
        "time_zone" => fydb_storage::timezone_offset_str(),
        "system_time_zone" => fydb_storage::timezone_name(),
        "init_connect" => String::new(),
        "have_ssl" | "have_openssl" => "DISABLED".to_string(),
        "have_dynamic_loading" => "NO".to_string(),
        "have_query_cache" => "NO".to_string(),
        "have_profiling" => "NO".to_string(),
        "profiling" => "OFF".to_string(),
        "default_storage_engine" | "storage_engine" => "FYDB".to_string(),
        "innodb_version" => "5.7.0".to_string(),
        "protocol_version" => "10".to_string(),
        "port" => "3306".to_string(),
        "server_id" => "1".to_string(),
        "hostname" => std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".to_string()),
        "pid_file" | "basedir" | "datadir" | "tmpdir" | "log_error" => {
            // Hide paths from non-superusers
            let is_super = session
                .authenticated_user
                .as_deref()
                .and_then(|u| state.catalog.read().get_user(u).ok())
                .is_some_and(|a| a.superuser);
            if is_super {
                match name {
                    "datadir" => state.redo_log_path.parent().map(|p| p.display().to_string()).unwrap_or_default(),
                    _ => String::new(),
                }
            } else {
                "<hidden>".to_string()
            }
        }
        "query_cache_type" | "query_cache_size" => "0".to_string(),
        "thread_stack" => "262144".to_string(),
        "tmp_table_size" => "16777216".to_string(),
        "max_heap_table_size" => "16777216".to_string(),
        "group_concat_max_len" => "1024".to_string(),
        "log_bin" => "OFF".to_string(),
        "binlog_format" => "ROW".to_string(),
        "read_only" | "super_read_only" => "OFF".to_string(),
        "performance_schema" => "ON".to_string(),
        "innodb_buffer_pool_size" => "134217728".to_string(), // 128 MB
        "innodb_lock_wait_timeout" => (state.lock_wait_timeout.as_secs()).to_string(),
        "innodb_deadlock_detect" => "ON".to_string(),
        _ => String::new(),
    }
}

/// Return SHOW COLLATION resultset.
pub fn show_collation_resultset(like: Option<&str>) -> TextResultset {
    let collations = vec![
        ("utf8mb4_general_ci", "utf8mb4", "45", "Yes", "Yes", "1"),
        ("utf8mb4_bin", "utf8mb4", "46", "", "Yes", "1"),
        ("utf8mb4_unicode_ci", "utf8mb4", "224", "", "Yes", "8"),
        ("utf8_general_ci", "utf8", "33", "Yes", "Yes", "1"),
        ("utf8_bin", "utf8", "83", "", "Yes", "1"),
        ("utf8_unicode_ci", "utf8", "192", "", "Yes", "8"),
        ("latin1_swedish_ci", "latin1", "8", "Yes", "Yes", "1"),
        ("latin1_bin", "latin1", "47", "", "Yes", "1"),
        ("binary", "binary", "63", "Yes", "Yes", "1"),
        ("ascii_general_ci", "ascii", "11", "Yes", "Yes", "1"),
    ];

    let rows: Vec<Vec<Option<String>>> = collations
        .into_iter()
        .filter(|(name, ..)| like.is_none_or(|p| text_like_matches(name, p)))
        .map(|(name, charset, id, default, compiled, sortlen)| {
            vec![
                Some(name.to_string()),
                Some(charset.to_string()),
                Some(id.to_string()),
                Some(default.to_string()),
                Some(compiled.to_string()),
                Some(sortlen.to_string()),
            ]
        })
        .collect();

    TextResultset {
        columns: vec![
            ColumnDefinition::string("", "", "Collation"),
            ColumnDefinition::string("", "", "Charset"),
            ColumnDefinition::int64("", "", "Id"),
            ColumnDefinition::string("", "", "Default"),
            ColumnDefinition::string("", "", "Compiled"),
            ColumnDefinition::int64("", "", "Sortlen"),
        ],
        rows,
    }
}

/// Return SHOW CHARACTER SET resultset.
pub fn show_character_set_resultset(like: Option<&str>) -> TextResultset {
    let charsets = vec![
        ("utf8mb4", "UTF-8 Unicode", "utf8mb4_general_ci", "4"),
        ("utf8", "UTF-8 Unicode", "utf8_general_ci", "3"),
        ("latin1", "cp1252 West European", "latin1_swedish_ci", "1"),
        ("binary", "Binary pseudo charset", "binary", "1"),
        ("ascii", "US ASCII", "ascii_general_ci", "1"),
    ];

    let rows: Vec<Vec<Option<String>>> = charsets
        .into_iter()
        .filter(|(name, ..)| like.is_none_or(|p| text_like_matches(name, p)))
        .map(|(name, desc, default_collation, maxlen)| {
            vec![
                Some(name.to_string()),
                Some(desc.to_string()),
                Some(default_collation.to_string()),
                Some(maxlen.to_string()),
            ]
        })
        .collect();

    TextResultset {
        columns: vec![
            ColumnDefinition::string("", "", "Charset"),
            ColumnDefinition::string("", "", "Description"),
            ColumnDefinition::string("", "", "Default collation"),
            ColumnDefinition::int64("", "", "Maxlen"),
        ],
        rows,
    }
}

fn compute_column_key_from_indexes(column_name: &str, indexes: &[IndexCatalog]) -> String {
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

/// Return SHOW FULL COLUMNS FROM table resultset.
pub fn show_full_columns(
    state: &ServerState,
    session: &SessionState,
    schema: &str,
    table_name: &str,
    like: Option<&str>,
) -> Result<TextResultset, ProtocolError> {
    let object_name = ObjectName {
        schema: Some(schema.to_string()),
        name: table_name.to_string(),
    };
    let (_, _, columns, indexes) =
        super::schema_views::load_object_definition(state, session, &object_name)?;

    let rows: Vec<Vec<Option<String>>> = columns
        .iter()
        .filter(|col| like.is_none_or(|p| text_like_matches(&col.name, p)))
        .map(|col| {
            let key = compute_column_key_from_indexes(&col.name, &indexes);
            let null_str = if col.nullable { "YES" } else { "NO" };
            let default_val = col.default_value.clone().unwrap_or_default();
            let extra = if col.auto_increment { "auto_increment".to_string() } else { String::new() };
            vec![
                Some(col.name.clone()),
                Some(col.data_type.clone()),
                Some("utf8mb4_general_ci".to_string()),
                Some(null_str.to_string()),
                Some(key),
                Some(default_val),
                Some(extra),
                Some("select,insert,update,references".to_string()),
                Some(String::new()), // Comment
            ]
        })
        .collect();

    Ok(TextResultset {
        columns: vec![
            ColumnDefinition::string("", "", "Field"),
            ColumnDefinition::string("", "", "Type"),
            ColumnDefinition::string("", "", "Collation"),
            ColumnDefinition::string("", "", "Null"),
            ColumnDefinition::string("", "", "Key"),
            ColumnDefinition::string("", "", "Default"),
            ColumnDefinition::string("", "", "Extra"),
            ColumnDefinition::string("", "", "Privileges"),
            ColumnDefinition::string("", "", "Comment"),
        ],
        rows,
    })
}

