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
use super::helpers::{
    require_user_admin_or_self, map_catalog_error, format_privilege_scope,
};
use super::query::{
    group_text_resultset, aggregate_text_resultset, sort_text_rows,
    apply_limit, project_text_resultset, resolve_column_index,
};

pub fn health_rows(state: &ServerState) -> Vec<Vec<String>> {
    let active_transactions = state.transaction_contexts.read().len();
    let write_locks = state.write_locks.lock().len();
    let live_sessions = state.live_sessions.read().len();
    let status = if active_transactions == 0 && write_locks == 0 {
        "OK"
    } else {
        "BUSY"
    };
    vec![vec![
        status.to_string(),
        format!(
            "{} live sessions, {} active transactions, {} write locks",
            live_sessions, active_transactions, write_locks
        ),
        active_transactions.to_string(),
        write_locks.to_string(),
        live_sessions.to_string(),
    ]]
}


pub fn variable_rows(state: &ServerState, session: &SessionState) -> Vec<Vec<String>> {
    let is_super = session
        .authenticated_user
        .as_deref()
        .and_then(|u| state.catalog.read().get_user(u).ok())
        .is_some_and(|a| a.superuser);

    let lc = if cfg!(target_os = "macos") || cfg!(target_os = "windows") { "1" } else { "0" };

    let mut rows = vec![
        vec!["autocommit".to_string(), if session.autocommit { "ON" } else { "OFF" }.to_string()],
        vec!["binlog_format".to_string(), "ROW".to_string()],
        vec!["character_set_client".to_string(), "utf8mb4".to_string()],
        vec!["character_set_connection".to_string(), "utf8mb4".to_string()],
        vec!["character_set_database".to_string(), "utf8mb4".to_string()],
        vec!["character_set_filesystem".to_string(), "utf8mb4".to_string()],
        vec!["character_set_results".to_string(), "utf8mb4".to_string()],
        vec!["character_set_server".to_string(), "utf8mb4".to_string()],
        vec!["checkpoint_after_transactions".to_string(), state.checkpoint_after_transactions.to_string()],
        vec!["collation_connection".to_string(), "utf8mb4_general_ci".to_string()],
        vec!["collation_database".to_string(), "utf8mb4_general_ci".to_string()],
        vec!["collation_server".to_string(), "utf8mb4_general_ci".to_string()],
        vec!["connect_timeout".to_string(), "10".to_string()],
        vec!["default_storage_engine".to_string(), "FYDB".to_string()],
        vec!["foreign_key_checks".to_string(), "1".to_string()],
        vec!["group_concat_max_len".to_string(), "1024".to_string()],
        vec!["have_dynamic_loading".to_string(), "NO".to_string()],
        vec!["have_openssl".to_string(), "DISABLED".to_string()],
        vec!["have_profiling".to_string(), "NO".to_string()],
        vec!["have_query_cache".to_string(), "NO".to_string()],
        vec!["have_ssl".to_string(), "DISABLED".to_string()],
        vec!["hostname".to_string(), std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".to_string())],
        vec!["init_connect".to_string(), String::new()],
        vec!["innodb_buffer_pool_size".to_string(), "134217728".to_string()],
        vec!["innodb_deadlock_detect".to_string(), "ON".to_string()],
        vec!["innodb_lock_wait_timeout".to_string(), state.lock_wait_timeout.as_secs().to_string()],
        vec!["innodb_version".to_string(), "5.7.0".to_string()],
        vec!["interactive_timeout".to_string(), "28800".to_string()],
        vec!["lock_wait_timeout_ms".to_string(), state.lock_wait_timeout.as_millis().to_string()],
        vec!["log_bin".to_string(), "OFF".to_string()],
        vec!["lower_case_table_names".to_string(), lc.to_string()],
        vec!["max_allowed_packet".to_string(), "67108864".to_string()],
        vec!["max_connections".to_string(), state.max_connections().to_string()],
        vec!["max_heap_table_size".to_string(), "16777216".to_string()],
        vec!["net_buffer_length".to_string(), "16384".to_string()],
        vec!["net_read_timeout".to_string(), "30".to_string()],
        vec!["net_write_timeout".to_string(), "30".to_string()],
        vec!["performance_schema".to_string(), "ON".to_string()],
        vec!["port".to_string(), "3306".to_string()],
        vec!["profiling".to_string(), "OFF".to_string()],
        vec!["protocol_version".to_string(), "10".to_string()],
        vec!["query_cache_size".to_string(), "0".to_string()],
        vec!["query_cache_type".to_string(), "0".to_string()],
        vec!["read_only".to_string(), "OFF".to_string()],
        vec!["server_id".to_string(), "1".to_string()],
        vec!["slow_query_threshold_ms".to_string(), state.slow_query_threshold.as_millis().to_string()],
        vec!["sql_auto_is_null".to_string(), "0".to_string()],
        vec!["sql_mode".to_string(), "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION".to_string()],
        vec!["sql_safe_updates".to_string(), "0".to_string()],
        vec!["storage_engine".to_string(), "FYDB".to_string()],
        vec!["super_read_only".to_string(), "OFF".to_string()],
        vec!["system_time_zone".to_string(), fydb_storage::timezone_name()],
        vec!["thread_stack".to_string(), "262144".to_string()],
        vec!["time_zone".to_string(), fydb_storage::timezone_offset_str()],
        vec!["tmp_table_size".to_string(), "16777216".to_string()],
        vec!["tx_isolation".to_string(), session.isolation_level.as_mysql_name().to_string()],
        vec!["unique_checks".to_string(), "1".to_string()],
        vec!["version".to_string(), "5.7.0-fydb-0.1".to_string()],
        vec!["version_comment".to_string(), "FYDB MySQL-compatible database".to_string()],
        vec!["version_compile_machine".to_string(), std::env::consts::ARCH.to_string()],
        vec!["version_compile_os".to_string(), std::env::consts::OS.to_string()],
        vec!["wait_timeout".to_string(), "28800".to_string()],
    ];

    // Internal filesystem paths are only visible to superusers.
    if is_super {
        rows.push(vec![
            "undo_log_path".to_string(),
            state.undo_log_path.display().to_string(),
        ]);
    }

    rows
}

pub fn lock_rows(locks: Vec<VisibleLock>) -> Vec<Vec<String>> {
    locks
        .into_iter()
        .map(|lock| vec![lock.resource_key, lock.lock_mode, lock.owners])
        .collect()
}

pub fn format_lock_owner(session_id: u64, sessions: &HashMap<u64, LiveSession>) -> String {
    let user = sessions
        .get(&session_id)
        .and_then(|session| session.user.clone())
        .unwrap_or_else(|| "unknown".to_string());
    format!("{session_id}:{user}")
}

pub fn owner_has_user(owner: &str, current_user: &str) -> bool {
    owner
        .split_once(':')
        .is_some_and(|(_, user)| user.eq_ignore_ascii_case(current_user))
}

pub fn processlist_rows(sessions: Vec<LiveSession>) -> Vec<Vec<String>> {
    let mut sessions = sessions;
    sessions.sort_by_key(|session| session.connection_id);
    sessions
        .into_iter()
        .map(|session| {
            vec![
                session.connection_id.to_string(),
                session.user.unwrap_or_else(|| "unauthenticated".to_string()),
                session.schema.unwrap_or_default(),
                session.command,
                connection_phase_name(session.phase).to_string(),
                if session.in_transaction {
                    "YES".to_string()
                } else {
                    "NO".to_string()
                },
                session.isolation_level.as_mysql_name().to_string(),
            ]
        })
        .collect()
}

pub fn transaction_rows(transactions: Vec<VisibleTransaction>) -> Vec<Vec<String>> {
    transactions
        .into_iter()
        .map(|transaction| {
            vec![
                transaction.session_id.to_string(),
                transaction.transaction_id.to_string(),
                transaction.snapshot_transaction_id.to_string(),
                transaction.isolation_level.as_mysql_name().to_string(),
                transaction.pending_mutations.to_string(),
                transaction.lock_keys.to_string(),
                transaction.savepoints.to_string(),
            ]
        })
        .collect()
}

pub fn show_processlist_resultset(sessions: Vec<LiveSession>) -> TextResultset {
    show_name_value_like_resultset(
        "",
        "",
        &["Id", "User", "db", "Command", "Phase", "In_transaction", "tx_isolation"],
        processlist_rows(sessions),
    )
}

pub fn show_health_resultset(state: &ServerState) -> TextResultset {
    show_name_value_like_resultset(
        "",
        "",
        &["Status", "Detail", "Active_transactions", "Write_locks", "Live_sessions"],
        health_rows(state),
    )
}

pub fn show_locks_resultset(locks: Vec<VisibleLock>) -> TextResultset {
    show_name_value_like_resultset("", "", &["Resource_key", "Lock_mode", "Owners"], lock_rows(locks))
}

pub fn show_transactions_resultset(transactions: Vec<VisibleTransaction>) -> TextResultset {
    show_name_value_like_resultset(
        "",
        "",
        &[
            "Session_id",
            "Transaction_id",
            "Snapshot_transaction_id",
            "tx_isolation",
            "Pending_mutations",
            "Lock_keys",
            "Savepoints",
        ],
        transaction_rows(transactions),
    )
}

pub fn show_engines_resultset() -> TextResultset {
    show_name_value_like_resultset(
        "",
        "",
        &["Engine", "Support", "Comment", "Transactions"],
        vec![vec![
            "FYDB".to_string(),
            "YES".to_string(),
            "FYDB transactional engine".to_string(),
            "YES".to_string(),
        ]],
    )
}

pub fn show_grants_resultset(
    state: &ServerState,
    session: &SessionState,
    username: &str,
) -> Result<TextResultset, ProtocolError> {
    require_user_admin_or_self(state, session, username)?;
    let account = state.read_catalog(session, |catalog| {
        catalog.get_user(username).map_err(map_catalog_error)
    })?;
    let mut rows = vec![vec![format!("GRANT USAGE ON *.* TO `{}`", account.username)]];
    if account.superuser {
        rows.push(vec![format!("GRANT SUPER ON *.* TO `{}`", account.username)]);
    }
    for grant in &account.grants {
        let scope = format_privilege_scope(grant.database.as_deref(), grant.table.as_deref());
        rows.push(vec![format!(
            "GRANT {} ON {} TO `{}`",
            grant.privilege.as_sql(),
            scope,
            account.username
        )]);
    }
    let column_name = format!("Grants for {}", account.username);
    Ok(TextResultset {
        columns: vec![ColumnDefinition::string("", "", column_name)],
        rows: rows
            .into_iter()
            .map(|row| row.into_iter().map(Some).collect())
            .collect(),
    })
}

pub fn show_create_user_resultset(
    state: &ServerState,
    session: &SessionState,
    username: &str,
) -> Result<TextResultset, ProtocolError> {
    require_user_admin_or_self(state, session, username)?;
    let account = state.read_catalog(session, |catalog| {
        catalog.get_user(username).map_err(map_catalog_error)
    })?;
    let create_user = if account.superuser {
        format!(
            "CREATE USER `{}` SUPERUSER IDENTIFIED BY '***'",
            account.username
        )
    } else {
        format!("CREATE USER `{}` IDENTIFIED BY '***'", account.username)
    };
    Ok(show_name_value_like_resultset(
        "",
        "",
        &["User", "Create User"],
        vec![vec![account.username, create_user]],
    ))
}

pub fn show_name_value_like_resultset(
    schema: &str,
    table: &str,
    columns: &[&str],
    rows: Vec<Vec<String>>,
) -> TextResultset {
    TextResultset {
        columns: columns
            .iter()
            .map(|column| ColumnDefinition::string(schema, table, *column))
            .collect(),
        rows: rows
            .into_iter()
            .map(|row| row.into_iter().map(Some).collect())
            .collect(),
    }
}

pub fn filter_resultset_first_column_like(
    mut resultset: TextResultset,
    pattern: Option<&str>,
) -> TextResultset {
    let Some(pattern) = pattern else {
        return resultset;
    };
    resultset.rows.retain(|row| {
        row.first()
            .and_then(|value| value.as_deref())
            .is_some_and(|value| text_like_matches(value, pattern))
    });
    resultset
}

pub fn connection_phase_name(phase: ConnectionPhase) -> &'static str {
    match phase {
        ConnectionPhase::Handshake => "Handshake",
        ConnectionPhase::AuthPending => "AuthPending",
        ConnectionPhase::Ready => "Ready",
        ConnectionPhase::Closed => "Closed",
    }
}

pub fn system_view_to_resultset(
    schema: &str,
    view: &SystemView,
    selected_columns: &[SelectProjection],
    aggregates: &[SelectAggregateItem],
    predicates: &[Predicate],
    group_by: &[String],
    having: &[Predicate],
    order_by: &[OrderBy],
    limit: Option<usize>,
) -> Result<TextResultset, ProtocolError> {
    let mut rows = filter_system_view_rows(&view.columns, &view.rows, predicates)?;
    if !group_by.is_empty() {
        return group_text_resultset(
            schema,
            &view.name,
            &view.columns,
            &rows,
            selected_columns,
            aggregates,
            group_by,
            having,
            order_by,
            limit,
        );
    }
    if !aggregates.is_empty() {
        return aggregate_text_resultset(
            schema,
            &view.name,
            &view.columns,
            &rows,
            aggregates,
            having,
            order_by,
            limit,
        );
    }
    if !having.is_empty() {
        return Err(ProtocolError::new(
            1235,
            SQLSTATE_NOT_SUPPORTED,
            "HAVING currently requires GROUP BY or aggregate functions",
        ));
    }
    sort_text_rows(&view.columns, &mut rows, order_by)?;
    apply_limit(&mut rows, limit);
    project_text_resultset(schema, &view.name, &view.columns, &rows, selected_columns)
}

pub fn filter_system_view_rows(
    columns: &[ColumnCatalog],
    rows: &[Vec<String>],
    predicates: &[Predicate],
) -> Result<Vec<Vec<String>>, ProtocolError> {
    filter_text_rows_by_predicates(columns, rows, predicates)
}

pub fn filter_text_rows_by_predicates(
    columns: &[ColumnCatalog],
    rows: &[Vec<String>],
    predicates: &[Predicate],
) -> Result<Vec<Vec<String>>, ProtocolError> {
    if predicates.is_empty() {
        return Ok(rows.to_vec());
    }

    let resolved_predicates = predicates
        .iter()
        .map(|predicate| {
            let column_index = resolve_column_index(columns, &predicate.column)?;
            Ok((column_index, columns[column_index].data_type.clone(), predicate))
        })
        .collect::<Result<Vec<_>, ProtocolError>>()?;

    Ok(rows
        .iter()
        .filter(|row| {
            resolved_predicates.iter().all(|(column_index, data_type, predicate)| {
                // Treat NULL sentinel as None
                let raw = row.get(*column_index).map(String::as_str);
                let value = raw.and_then(|s| if s == fydb_storage::NULL_SENTINEL { None } else { Some(s) });
                nullable_system_view_predicate_matches(
                    data_type,
                    value,
                    predicate,
                )
            })
        })
        .cloned()
        .collect())
}

pub fn filter_optional_text_rows_by_predicates(
    columns: &[ColumnCatalog],
    rows: &[Vec<Option<String>>],
    predicates: &[Predicate],
) -> Result<Vec<Vec<Option<String>>>, ProtocolError> {
    if predicates.is_empty() {
        return Ok(rows.to_vec());
    }

    let resolved_predicates = predicates
        .iter()
        .map(|predicate| {
            let column_index = resolve_column_index(columns, &predicate.column)?;
            Ok((column_index, columns[column_index].data_type.clone(), predicate))
        })
        .collect::<Result<Vec<_>, ProtocolError>>()?;

    Ok(rows
        .iter()
        .filter(|row| {
            resolved_predicates.iter().all(|(column_index, data_type, predicate)| {
                nullable_system_view_predicate_matches(
                    data_type,
                    row.get(*column_index).and_then(|value| value.as_deref()),
                    predicate,
                )
            })
        })
        .cloned()
        .collect())
}

pub fn nullable_system_view_predicate_matches(
    data_type: &str,
    value: Option<&str>,
    predicate: &Predicate,
) -> bool {
    match predicate.operator {
        SqlPredicateOperator::IsNull => return value.is_none(),
        SqlPredicateOperator::IsNotNull => return value.is_some(),
        _ => {}
    }

    let Some(value) = value else {
        return false;
    };

    match predicate.operator {
        SqlPredicateOperator::Like => return text_like_matches(value, &predicate.value),
        SqlPredicateOperator::NotLike => return !text_like_matches(value, &predicate.value),
        _ => {}
    }

    match compare_text_values(data_type, value, &predicate.value) {
        CmpOrdering::Less => matches!(
            predicate.operator,
            SqlPredicateOperator::Lt | SqlPredicateOperator::Lte | SqlPredicateOperator::NotEq
        ),
        CmpOrdering::Equal => matches!(
            predicate.operator,
            SqlPredicateOperator::Eq
                | SqlPredicateOperator::Lte
                | SqlPredicateOperator::Gte
        ),
        CmpOrdering::Greater => matches!(
            predicate.operator,
            SqlPredicateOperator::Gt | SqlPredicateOperator::Gte | SqlPredicateOperator::NotEq
        ),
    }
}

pub fn text_like_matches(value: &str, pattern: &str) -> bool {
    text_like_matches_chars(&value.chars().collect::<Vec<_>>(), &pattern.chars().collect::<Vec<_>>())
}

/// Replace single-quoted string literals with '***' to prevent sensitive data leaks in logs.
pub fn redact_sql_literals(sql: &str) -> String {
    let mut result = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            loop {
                match chars.next() {
                    Some('\'') => {
                        if chars.peek() == Some(&'\'') {
                            chars.next();
                            continue;
                        }
                        break;
                    }
                    Some('\\') => { let _ = chars.next(); }
                    Some(_) => {}
                    None => break,
                }
            }
            result.push_str("'***'");
        } else {
            result.push(ch);
        }
    }
    result
}

pub fn text_like_matches_chars(value: &[char], pattern: &[char]) -> bool {
    match pattern.split_first() {
        None => value.is_empty(),
        Some((&'%', rest)) => {
            text_like_matches_chars(value, rest)
                || (!value.is_empty() && text_like_matches_chars(&value[1..], pattern))
        }
        Some((&'_', rest)) => !value.is_empty() && text_like_matches_chars(&value[1..], rest),
        Some((&ch, rest)) => {
            !value.is_empty()
                && value[0].to_ascii_lowercase() == ch.to_ascii_lowercase()
                && text_like_matches_chars(&value[1..], rest)
        }
    }
}

pub fn text_like_matches_bytes(value: &[u8], pattern: &[u8]) -> bool {
    match pattern.split_first() {
        None => value.is_empty(),
        Some((&b'%', rest)) => {
            text_like_matches_bytes(value, rest)
                || (!value.is_empty() && text_like_matches_bytes(&value[1..], pattern))
        }
        Some((&b'_', rest)) => !value.is_empty() && text_like_matches_bytes(&value[1..], rest),
        Some((&byte, rest)) => {
            !value.is_empty() && value[0] == byte && text_like_matches_bytes(&value[1..], rest)
        }
    }
}

pub fn compare_text_values(data_type: &str, left: &str, right: &str) -> CmpOrdering {
    let base = data_type.split('(').next().unwrap_or(data_type).trim().to_ascii_uppercase();
    match base.as_str() {
        "INT" | "INTEGER" | "BIGINT" | "TINYINT" | "SMALLINT" => left
            .parse::<i64>()
            .ok()
            .zip(right.parse::<i64>().ok())
            .map_or_else(|| left.cmp(right), |(left, right)| left.cmp(&right)),
        "DECIMAL" | "FLOAT" | "DOUBLE" => left
            .parse::<f64>()
            .ok()
            .zip(right.parse::<f64>().ok())
            .and_then(|(left, right)| left.partial_cmp(&right))
            .unwrap_or_else(|| left.cmp(right)),
        _ => left.cmp(right),
    }
}
