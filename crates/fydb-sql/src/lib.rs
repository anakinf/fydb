pub mod ast;
pub(crate) mod parse_util;
pub(crate) mod parse_ddl;
pub(crate) mod parse_dml;
pub(crate) mod parse_show;
pub(crate) mod parse_session;

pub use ast::*;
use parse_util::*;
use parse_ddl::*;
use parse_dml::*;
use parse_show::*;
use parse_session::*;

pub fn classify(sql: &str) -> ParsedStatement {
    let trimmed = sql.trim();
    let head = trimmed
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();

    let kind = match head.as_str() {
        "SELECT" => StatementKind::Select,
        "SET" => StatementKind::Set,
        "INSERT" | "REPLACE" => StatementKind::Insert,
        "UPDATE" => StatementKind::Update,
        "DELETE" => StatementKind::Delete,
        "CREATE" => StatementKind::Create,
        "ALTER" => StatementKind::Alter,
        "DROP" => StatementKind::Drop,
        "SHOW" => StatementKind::Show,
        "EXPLAIN" | "DESCRIBE" | "DESC" => StatementKind::Explain,
        "BEGIN" | "START" => StatementKind::Begin,
        "COMMIT" => StatementKind::Commit,
        "ROLLBACK" => StatementKind::Rollback,
        "SAVEPOINT" => StatementKind::Savepoint,
        "RELEASE" => StatementKind::Release,
        "CHECKPOINT" => StatementKind::Checkpoint,
        "USE" => StatementKind::Use,
        "GRANT" => StatementKind::Create,
        "REVOKE" => StatementKind::Drop,
        "FLUSH" => StatementKind::Unknown,
        "RENAME" => StatementKind::Alter,
        _ => StatementKind::Unknown,
    };

    ParsedStatement {
        raw_sql: trimmed.to_string(),
        kind,
    }
}

pub fn parse_minimal(sql: &str) -> MinimalStatement {
    let parsed = classify(sql);
    let normalized = trim_statement_ending(&parsed.raw_sql);
    let upper = normalized.to_ascii_uppercase();
    let canonical_upper = normalized
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase();
    let tokens: Vec<&str> = normalized.split_whitespace().collect();

    if let Some(statement) = parse_explain_statement(&normalized) {
        return statement;
    }

    if canonical_upper == "SELECT 1" {
        return MinimalStatement::SelectOne;
    }

    if canonical_upper == "SELECT @@TX_ISOLATION"
        || canonical_upper == "SELECT @@TRANSACTION_ISOLATION"
    {
        return MinimalStatement::SelectTxIsolation;
    }

    if canonical_upper == "SELECT @@VERSION" || canonical_upper == "SELECT VERSION()" {
        return MinimalStatement::SelectVersion;
    }

    if canonical_upper == "SELECT DATABASE()" || canonical_upper == "SELECT SCHEMA()" {
        return MinimalStatement::SelectDatabase;
    }

    if canonical_upper == "SELECT CURRENT_USER()"
        || canonical_upper == "SELECT CURRENT_USER"
        || canonical_upper == "SELECT USER()"
    {
        return MinimalStatement::SelectCurrentUser;
    }

    if canonical_upper == "SELECT CONNECTION_ID()" {
        return MinimalStatement::SelectConnectionId;
    }

    if let Some(statement) = parse_select_system_variables(&normalized) {
        return statement;
    }

    if upper == "BEGIN" || upper == "START TRANSACTION" {
        return MinimalStatement::Begin;
    }

    if upper == "COMMIT" {
        return MinimalStatement::Commit;
    }

    if upper == "ROLLBACK" {
        return MinimalStatement::Rollback;
    }

    if let Some(statement) = parse_rollback_to_savepoint_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_savepoint_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_release_savepoint_statement(&normalized) {
        return statement;
    }

    if upper == "CHECKPOINT" {
        return MinimalStatement::Checkpoint;
    }

    if let Some(statement) = parse_backup_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_inspect_backup_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_restore_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_databases_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_tables_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_users_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_grants_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_create_user_statement(&normalized) {
        return statement;
    }

    if upper == "SHOW PROCESSLIST" || upper == "SHOW FULL PROCESSLIST" {
        return MinimalStatement::ShowProcesslist;
    }

    if upper == "SHOW HEALTH" {
        return MinimalStatement::ShowHealth;
    }

    if upper == "SHOW LOCKS" {
        return MinimalStatement::ShowLocks;
    }

    if upper == "SHOW TRANSACTIONS" {
        return MinimalStatement::ShowTransactions;
    }

    if let Some(statement) = parse_show_status_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_variables_statement(&normalized) {
        return statement;
    }

    if upper == "SHOW ENGINES" {
        return MinimalStatement::ShowEngines;
    }

    if let Some(statement) = parse_kill_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_table_status_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_columns_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_full_columns_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_full_tables_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_collation_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_character_set_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_create_database_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_create_table_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_show_indexes_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_check_table_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_analyze_table_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_optimize_table_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_describe_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_set_session_isolation_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_create_database_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_create_user_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_alter_user_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_alter_table_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_rename_table_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_drop_user_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_drop_database_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_create_table_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_drop_table_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_truncate_table_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_create_index_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_insert_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_select_all_statement(&normalized) {
        // Check if this is actually a UNION query
        if let Some(union_stmt) = try_parse_union(sql) {
            return union_stmt;
        }
        return statement;
    }

    if let Some(statement) = parse_select_expr_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_update_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_delete_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_drop_index_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_grant_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_revoke_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_flush_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_set_names_statement(&normalized) {
        return statement;
    }

    if let Some(statement) = parse_set_variable_statement(&normalized) {
        return statement;
    }

    if upper == "SHOW ENGINE STATUS" || upper == "SHOW ENGINE INNODB STATUS" {
        return MinimalStatement::ShowEngineStatus;
    }

    if upper == "SHOW WARNINGS" {
        return MinimalStatement::ShowWarnings;
    }

    if tokens.len() >= 2 && tokens[0].eq_ignore_ascii_case("USE") {
        return MinimalStatement::UseDatabase {
            name: normalize_identifier(tokens[1]),
        };
    }

    // -----------------------------------------------------------------------
    // Stored procedures / functions
    // -----------------------------------------------------------------------
    if let Some(s) = parse_create_procedure_statement(&normalized) {
        return s;
    }
    if let Some(s) = parse_drop_procedure_statement(&normalized) {
        return s;
    }
    if let Some(s) = parse_call_statement(&normalized) {
        return s;
    }
    if let Some(s) = parse_create_function_statement(&normalized) {
        return s;
    }
    if let Some(s) = parse_drop_function_statement(&normalized) {
        return s;
    }

    // SHOW PROCEDURE STATUS / SHOW FUNCTION STATUS
    if upper.starts_with("SHOW PROCEDURE STATUS") {
        let rest = &normalized["SHOW PROCEDURE STATUS".len()..];
        let like = split_show_like_clause(rest.trim()).and_then(|(_, l)| l);
        return MinimalStatement::ShowProcedureStatus { like };
    }
    if upper.starts_with("SHOW FUNCTION STATUS") {
        let rest = &normalized["SHOW FUNCTION STATUS".len()..];
        let like = split_show_like_clause(rest.trim()).and_then(|(_, l)| l);
        return MinimalStatement::ShowFunctionStatus { like };
    }
    if upper.starts_with("SHOW CREATE PROCEDURE ") {
        let rest = &normalized["SHOW CREATE PROCEDURE ".len()..];
        if let Some(name) = parse_object_name(rest.trim()) {
            return MinimalStatement::ShowCreateProcedure { name };
        }
    }
    if upper.starts_with("SHOW CREATE FUNCTION ") {
        let rest = &normalized["SHOW CREATE FUNCTION ".len()..];
        if let Some(name) = parse_object_name(rest.trim()) {
            return MinimalStatement::ShowCreateFunction { name };
        }
    }

    // -----------------------------------------------------------------------
    // Triggers
    // -----------------------------------------------------------------------
    if let Some(s) = parse_create_trigger_statement(&normalized) {
        return s;
    }
    if let Some(s) = parse_drop_trigger_statement(&normalized) {
        return s;
    }
    if upper.starts_with("SHOW TRIGGERS") {
        let rest = &normalized["SHOW TRIGGERS".len()..];
        let like = split_show_like_clause(rest.trim()).and_then(|(_, l)| l);
        return MinimalStatement::ShowTriggers { database: None, like };
    }
    if upper.starts_with("SHOW CREATE TRIGGER ") {
        let name = normalized["SHOW CREATE TRIGGER ".len()..].trim().to_string();
        return MinimalStatement::ShowCreateTrigger { name: strip_identifier_quotes(&name) };
    }

    // -----------------------------------------------------------------------
    // Events
    // -----------------------------------------------------------------------
    if let Some(s) = parse_create_event_statement(&normalized) {
        return s;
    }
    if let Some(s) = parse_drop_event_statement(&normalized) {
        return s;
    }
    if upper.starts_with("SHOW EVENTS") {
        let rest = &normalized["SHOW EVENTS".len()..];
        let like = split_show_like_clause(rest.trim()).and_then(|(_, l)| l);
        return MinimalStatement::ShowEvents { database: None, like };
    }

    // -----------------------------------------------------------------------
    // Misc compatibility
    // -----------------------------------------------------------------------
    if upper.starts_with("DELIMITER") {
        let delim = normalized["DELIMITER".len()..].trim().to_string();
        return MinimalStatement::Delimiter { delimiter: delim };
    }

    // -----------------------------------------------------------------------
    // Replication / Binlog
    // -----------------------------------------------------------------------
    if upper == "SHOW MASTER STATUS" {
        return MinimalStatement::ShowMasterStatus;
    }
    if upper == "RESET MASTER" {
        return MinimalStatement::ResetMaster;
    }
    if upper.starts_with("SHOW BINLOG EVENTS") {
        let rest = upper["SHOW BINLOG EVENTS".len()..].trim().to_string();
        let limit = if rest.starts_with("LIMIT ") {
            rest["LIMIT ".len()..].trim().parse::<usize>().ok()
        } else {
            None
        };
        return MinimalStatement::ShowBinlogEvents { limit };
    }
    if upper.starts_with("PURGE BINLOG TO ") {
        let rest = normalized["PURGE BINLOG TO ".len()..].trim();
        if let Ok(position) = rest.parse::<u64>() {
            return MinimalStatement::PurgeBinlogTo { position };
        }
    }

    // -----------------------------------------------------------------------
    // Metrics & Observability
    // -----------------------------------------------------------------------
    if upper.starts_with("SHOW METRICS") {
        let rest = &normalized["SHOW METRICS".len()..];
        let like = split_show_like_clause(rest.trim()).and_then(|(_, l)| l);
        return MinimalStatement::ShowMetrics { like };
    }

    // -----------------------------------------------------------------------
    // Audit
    // -----------------------------------------------------------------------
    if upper.starts_with("SHOW AUDIT LOG") {
        let rest = upper["SHOW AUDIT LOG".len()..].trim().to_string();
        let limit = if rest.starts_with("LIMIT ") {
            rest["LIMIT ".len()..].trim().parse::<usize>().ok()
        } else {
            None
        };
        return MinimalStatement::ShowAuditLog { limit };
    }

    // -----------------------------------------------------------------------
    // Views
    // -----------------------------------------------------------------------
    if let Some(s) = parse_create_view_statement(&normalized) {
        return s;
    }
    if let Some(s) = parse_drop_view_statement(&normalized) {
        return s;
    }
    if upper.starts_with("SHOW CREATE VIEW ") {
        let rest = &normalized["SHOW CREATE VIEW ".len()..];
        if let Some(name) = parse_object_name(rest.trim()) {
            return MinimalStatement::ShowCreateView { name };
        }
    }

    MinimalStatement::Unsupported(parsed)
}

fn try_parse_union(sql: &str) -> Option<MinimalStatement> {
    let normalized = trim_statement_ending(sql);
    let upper = normalized.to_ascii_uppercase();
    // Find UNION [ALL] at top level (not inside parens/quotes)
    // We search for UNION ALL first, then UNION.
    let (union_pos, is_all, kw_len) = if let Some(pos) = find_keyword_outside_quotes(&upper, "UNION ALL") {
        (pos, true, "UNION ALL".len())
    } else if let Some(pos) = find_keyword_outside_quotes(&upper, "UNION") {
        (pos, false, "UNION".len())
    } else {
        return None;
    };
    let left_sql = normalized[..union_pos].trim();
    let right_sql = normalized[union_pos + kw_len..].trim();
    if left_sql.is_empty() || right_sql.is_empty() {
        return None;
    }
    let left = parse_minimal(left_sql);
    let right = parse_minimal(right_sql);
    if matches!(left, MinimalStatement::Unsupported(_)) || matches!(right, MinimalStatement::Unsupported(_)) {
        return None;
    }
    Some(MinimalStatement::Union {
        left: Box::new(left),
        right: Box::new(right),
        all: is_all,
    })
}

fn parse_create_view_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    let (or_replace, rest) = if upper.starts_with("CREATE OR REPLACE VIEW ") {
        (true, sql["CREATE OR REPLACE VIEW ".len()..].trim())
    } else if upper.starts_with("CREATE VIEW ") {
        (false, sql["CREATE VIEW ".len()..].trim())
    } else {
        return None;
    };
    let rest_upper = rest.to_ascii_uppercase();
    let as_pos = find_keyword_outside_quotes(&rest_upper, "AS")?;
    let name_str = rest[..as_pos].trim();
    let body = rest[as_pos + "AS".len()..].trim();
    let name = parse_object_name(name_str)?;
    if body.is_empty() {
        return None;
    }
    Some(MinimalStatement::CreateView { name, or_replace, body: body.to_string() })
}

fn parse_drop_view_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    let (if_exists, rest) = if upper.starts_with("DROP VIEW IF EXISTS ") {
        (true, sql["DROP VIEW IF EXISTS ".len()..].trim())
    } else if upper.starts_with("DROP VIEW ") {
        (false, sql["DROP VIEW ".len()..].trim())
    } else {
        return None;
    };
    let name = parse_object_name(rest)?;
    Some(MinimalStatement::DropView { name, if_exists })
}

#[cfg(test)]
mod tests {
    use super::{
        AlterTableAction, Assignment, ColumnSpec, CreateTableIndexSpec, IsolationLevelSpec,
        MinimalStatement, ObjectName, OrderBy, Predicate, PredicateOperator, SelectAggregate,
        SelectAggregateItem, SelectJoin, SelectJoinType, SelectProjection, SetScope,
        SubqueryPredicate, SystemVariableRef, StatementKind, classify,
        parse_minimal,
    };

    #[test]
    fn classify_select_statement() {
        let parsed = classify("select * from t");
        assert_eq!(parsed.kind, StatementKind::Select);
    }

    #[test]
    fn classify_set_statement() {
        let parsed = classify("set session transaction isolation level read committed");
        assert_eq!(parsed.kind, StatementKind::Set);
    }

    #[test]
    fn parse_show_databases_statement() {
        let parsed = parse_minimal("SHOW DATABASES;");
        assert_eq!(parsed, MinimalStatement::ShowDatabases { like: None });
    }

    #[test]
    fn parse_explain_select_statement() {
        let parsed = parse_minimal("EXPLAIN SELECT * FROM users WHERE id >= 10");
        assert_eq!(
            parsed,
            MinimalStatement::Explain {
                statement: Box::new(MinimalStatement::SelectAllFrom {
                    distinct: false,
                    selected_columns: Vec::new(),
                    aggregates: Vec::new(),
                    name: ObjectName {
                        schema: None,
                        name: "users".to_string(),
                    },
                    base_alias: None,
                    joins: vec![],
                    predicates: vec![Predicate {
                        column: "id".to_string(),
                        operator: PredicateOperator::Gte,
                        value: "10".to_string(),
                    }],
                    subquery_predicates: vec![],
or_groups: vec![],
                    group_by: Vec::new(),
                    having: Vec::new(),
                    order_by: Vec::new(),
                    limit: None,
                }),
            }
        );
    }

    #[test]
    fn parse_create_database_statement() {
        let parsed = parse_minimal("CREATE DATABASE `demo`;");
        assert_eq!(
            parsed,
            MinimalStatement::CreateDatabase {
                name: "demo".to_string(),
                if_not_exists: false,
            }
        );
    }

    #[test]
    fn parse_create_database_if_not_exists_statement() {
        let parsed = parse_minimal("CREATE DATABASE IF NOT EXISTS demo");
        assert_eq!(
            parsed,
            MinimalStatement::CreateDatabase {
                name: "demo".to_string(),
                if_not_exists: true,
            }
        );
    }

    #[test]
    fn parse_drop_database_statement() {
        let parsed = parse_minimal("DROP DATABASE `demo`;");
        assert_eq!(
            parsed,
            MinimalStatement::DropDatabase {
                name: "demo".to_string(),
                if_exists: false,
            }
        );
    }

    #[test]
    fn parse_drop_database_if_exists_statement() {
        let parsed = parse_minimal("DROP DATABASE IF EXISTS demo");
        assert_eq!(
            parsed,
            MinimalStatement::DropDatabase {
                name: "demo".to_string(),
                if_exists: true,
            }
        );
    }

    #[test]
    fn parse_show_tables_statement() {
        let parsed = parse_minimal("SHOW TABLES");
        assert_eq!(
            parsed,
            MinimalStatement::ShowTables {
                database: None,
                like: None,
            }
        );
    }

    #[test]
    fn parse_show_schemas_statement() {
        let parsed = parse_minimal("SHOW SCHEMAS");
        assert_eq!(parsed, MinimalStatement::ShowDatabases { like: None });
    }

    #[test]
    fn parse_show_databases_like_statement() {
        let parsed = parse_minimal("SHOW DATABASES LIKE '%schema'");
        assert_eq!(
            parsed,
            MinimalStatement::ShowDatabases {
                like: Some("%schema".to_string()),
            }
        );
    }

    #[test]
    fn parse_show_tables_like_statement() {
        let parsed = parse_minimal("SHOW TABLES LIKE 'user%'");
        assert_eq!(
            parsed,
            MinimalStatement::ShowTables {
                database: None,
                like: Some("user%".to_string()),
            }
        );
    }

    #[test]
    fn parse_show_tables_from_statement() {
        let parsed = parse_minimal("SHOW TABLES FROM default");
        assert_eq!(
            parsed,
            MinimalStatement::ShowTables {
                database: Some("default".to_string()),
                like: None,
            }
        );
    }

    #[test]
    fn parse_show_tables_from_like_statement() {
        let parsed = parse_minimal("SHOW TABLES FROM default LIKE 'user%'");
        assert_eq!(
            parsed,
            MinimalStatement::ShowTables {
                database: Some("default".to_string()),
                like: Some("user%".to_string()),
            }
        );
    }

    #[test]
    fn parse_show_users_statement() {
        let parsed = parse_minimal("SHOW USERS");
        assert_eq!(parsed, MinimalStatement::ShowUsers { like: None });
    }

    #[test]
    fn parse_show_users_like_statement() {
        let parsed = parse_minimal("SHOW USERS LIKE 'ro%'");
        assert_eq!(
            parsed,
            MinimalStatement::ShowUsers {
                like: Some("ro%".to_string()),
            }
        );
    }

    #[test]
    fn parse_show_grants_statement() {
        let parsed = parse_minimal("SHOW GRANTS");
        assert_eq!(parsed, MinimalStatement::ShowGrants { username: None });
    }

    #[test]
    fn parse_show_grants_for_user_statement() {
        let parsed = parse_minimal("SHOW GRANTS FOR app");
        assert_eq!(
            parsed,
            MinimalStatement::ShowGrants {
                username: Some("app".to_string())
            }
        );
    }

    #[test]
    fn parse_show_create_user_statement() {
        let parsed = parse_minimal("SHOW CREATE USER app");
        assert_eq!(
            parsed,
            MinimalStatement::ShowCreateUser {
                username: "app".to_string()
            }
        );
    }

    #[test]
    fn parse_show_processlist_statement() {
        let parsed = parse_minimal("SHOW FULL PROCESSLIST");
        assert_eq!(parsed, MinimalStatement::ShowProcesslist);
    }

    #[test]
    fn parse_show_health_statement() {
        let parsed = parse_minimal("SHOW HEALTH");
        assert_eq!(parsed, MinimalStatement::ShowHealth);
    }

    #[test]
    fn parse_show_locks_statement() {
        let parsed = parse_minimal("SHOW LOCKS");
        assert_eq!(parsed, MinimalStatement::ShowLocks);
    }

    #[test]
    fn parse_show_transactions_statement() {
        let parsed = parse_minimal("SHOW TRANSACTIONS");
        assert_eq!(parsed, MinimalStatement::ShowTransactions);
    }

    #[test]
    fn parse_kill_statement() {
        let parsed = parse_minimal("KILL 42");
        assert_eq!(
            parsed,
            MinimalStatement::KillConnection { connection_id: 42 }
        );
    }

    #[test]
    fn parse_kill_connection_statement() {
        let parsed = parse_minimal("KILL CONNECTION 42");
        assert_eq!(
            parsed,
            MinimalStatement::KillConnection { connection_id: 42 }
        );
    }

    #[test]
    fn parse_show_engines_statement() {
        let parsed = parse_minimal("SHOW ENGINES");
        assert_eq!(parsed, MinimalStatement::ShowEngines);
    }

    #[test]
    fn parse_show_table_status_statement() {
        let parsed = parse_minimal("SHOW TABLE STATUS FROM default");
        assert_eq!(
            parsed,
            MinimalStatement::ShowTableStatus {
                database: Some("default".to_string()),
                like: None,
            }
        );
    }

    #[test]
    fn parse_show_table_status_like_statement() {
        let parsed = parse_minimal("SHOW TABLE STATUS LIKE 'us%'");
        assert_eq!(
            parsed,
            MinimalStatement::ShowTableStatus {
                database: None,
                like: Some("us%".to_string()),
            }
        );
    }

    #[test]
    fn parse_show_table_status_from_like_statement() {
        let parsed = parse_minimal("SHOW TABLE STATUS FROM default LIKE 'us%'");
        assert_eq!(
            parsed,
            MinimalStatement::ShowTableStatus {
                database: Some("default".to_string()),
                like: Some("us%".to_string()),
            }
        );
    }

    #[test]
    fn parse_show_status_statement() {
        let parsed = parse_minimal("SHOW GLOBAL STATUS");
        assert_eq!(parsed, MinimalStatement::ShowStatus { like: None });
    }

    #[test]
    fn parse_show_status_like_statement() {
        let parsed = parse_minimal("SHOW STATUS LIKE 'Redo%'");
        assert_eq!(
            parsed,
            MinimalStatement::ShowStatus {
                like: Some("Redo%".to_string()),
            }
        );
    }

    #[test]
    fn parse_show_variables_statement() {
        let parsed = parse_minimal("SHOW VARIABLES");
        assert_eq!(parsed, MinimalStatement::ShowVariables { like: None });
    }

    #[test]
    fn parse_show_variables_like_statement() {
        let parsed = parse_minimal("SHOW VARIABLES LIKE 'tx_%'");
        assert_eq!(
            parsed,
            MinimalStatement::ShowVariables {
                like: Some("tx_%".to_string()),
            }
        );
    }

    #[test]
    fn parse_show_columns_statement() {
        let parsed = parse_minimal("SHOW COLUMNS FROM default.users");
        assert_eq!(
            parsed,
            MinimalStatement::ShowColumns {
                name: ObjectName {
                    schema: Some("default".to_string()),
                    name: "users".to_string(),
                },
                like: None,
            }
        );
    }

    #[test]
    fn parse_show_columns_like_statement() {
        let parsed = parse_minimal("SHOW COLUMNS FROM default.users LIKE 'na%'");
        assert_eq!(
            parsed,
            MinimalStatement::ShowColumns {
                name: ObjectName {
                    schema: Some("default".to_string()),
                    name: "users".to_string(),
                },
                like: Some("na%".to_string()),
            }
        );
    }

    #[test]
    fn parse_show_create_database_statement() {
        let parsed = parse_minimal("SHOW CREATE DATABASE `demo`");
        assert_eq!(
            parsed,
            MinimalStatement::ShowCreateDatabase {
                name: "demo".to_string(),
            }
        );
    }

    #[test]
    fn parse_show_create_table_statement() {
        let parsed = parse_minimal("SHOW CREATE TABLE users");
        assert_eq!(
            parsed,
            MinimalStatement::ShowCreateTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_show_create_function_statement() {
        let parsed = parse_minimal("SHOW CREATE FUNCTION `testdb`.`NewFunc`");
        assert_eq!(
            parsed,
            MinimalStatement::ShowCreateFunction {
                name: ObjectName {
                    schema: Some("testdb".to_string()),
                    name: "NewFunc".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_check_table_statement() {
        let parsed = parse_minimal("CHECK TABLE users");
        assert_eq!(
            parsed,
            MinimalStatement::CheckTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_analyze_table_statement() {
        let parsed = parse_minimal("ANALYZE TABLE demo.users");
        assert_eq!(
            parsed,
            MinimalStatement::AnalyzeTable {
                name: ObjectName {
                    schema: Some("demo".to_string()),
                    name: "users".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_optimize_table_statement() {
        let parsed = parse_minimal("OPTIMIZE TABLE users");
        assert_eq!(
            parsed,
            MinimalStatement::OptimizeTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_show_indexes_statement() {
        let parsed = parse_minimal("SHOW INDEX FROM default.users");
        assert_eq!(
            parsed,
            MinimalStatement::ShowIndexes {
                name: ObjectName {
                    schema: Some("default".to_string()),
                    name: "users".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_show_keys_statement() {
        let parsed = parse_minimal("SHOW KEYS IN users");
        assert_eq!(
            parsed,
            MinimalStatement::ShowIndexes {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_describe_statement() {
        let parsed = parse_minimal("DESCRIBE users");
        assert_eq!(
            parsed,
            MinimalStatement::DescribeTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                like: None,
            }
        );
    }

    #[test]
    fn parse_desc_table_statement() {
        let parsed = parse_minimal("DESC TABLE demo.users");
        assert_eq!(
            parsed,
            MinimalStatement::DescribeTable {
                name: ObjectName {
                    schema: Some("demo".to_string()),
                    name: "users".to_string(),
                },
                like: None,
            }
        );
    }

    #[test]
    fn parse_describe_like_statement() {
        let parsed = parse_minimal("DESC users LIKE 'na%'");
        assert_eq!(
            parsed,
            MinimalStatement::DescribeTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                like: Some("na%".to_string()),
            }
        );
    }

    #[test]
    fn parse_checkpoint_statement() {
        let parsed = parse_minimal("CHECKPOINT");
        assert_eq!(parsed, MinimalStatement::Checkpoint);
    }

    #[test]
    fn parse_select_tx_isolation_statement() {
        let parsed = parse_minimal("SELECT @@tx_isolation");
        assert_eq!(parsed, MinimalStatement::SelectTxIsolation);
    }

    #[test]
    fn parse_set_session_read_committed_statement() {
        let parsed = parse_minimal("SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED");
        assert_eq!(
            parsed,
            MinimalStatement::SetSessionIsolationLevel {
                level: IsolationLevelSpec::ReadCommitted,
            }
        );
    }

    #[test]
    fn parse_set_repeatable_read_statement_without_session_keyword() {
        let parsed = parse_minimal("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ");
        assert_eq!(
            parsed,
            MinimalStatement::SetSessionIsolationLevel {
                level: IsolationLevelSpec::RepeatableRead,
            }
        );
    }

    #[test]
    fn parse_savepoint_statement() {
        let parsed = parse_minimal("SAVEPOINT sp1");
        assert_eq!(
            parsed,
            MinimalStatement::Savepoint {
                name: "sp1".to_string(),
            }
        );
    }

    #[test]
    fn parse_rollback_to_savepoint_statement() {
        let parsed = parse_minimal("ROLLBACK TO SAVEPOINT sp1");
        assert_eq!(
            parsed,
            MinimalStatement::RollbackToSavepoint {
                name: "sp1".to_string(),
            }
        );
    }

    #[test]
    fn parse_release_savepoint_statement() {
        let parsed = parse_minimal("RELEASE SAVEPOINT sp1");
        assert_eq!(
            parsed,
            MinimalStatement::ReleaseSavepoint {
                name: "sp1".to_string(),
            }
        );
    }

    #[test]
    fn parse_create_user_statement() {
        let parsed = parse_minimal("CREATE USER alice IDENTIFIED BY 'secret'");
        assert_eq!(
            parsed,
            MinimalStatement::CreateUser {
                username: "alice".to_string(),
                password: "secret".to_string(),
                superuser: false,
                if_not_exists: false,
            }
        );
    }

    #[test]
    fn parse_create_user_if_not_exists_statement() {
        let parsed = parse_minimal("CREATE USER IF NOT EXISTS alice IDENTIFIED BY 'secret'");
        assert_eq!(
            parsed,
            MinimalStatement::CreateUser {
                username: "alice".to_string(),
                password: "secret".to_string(),
                superuser: false,
                if_not_exists: true,
            }
        );
    }

    #[test]
    fn parse_create_superuser_statement() {
        let parsed = parse_minimal("CREATE USER admin SUPERUSER IDENTIFIED BY 'admin'");
        assert_eq!(
            parsed,
            MinimalStatement::CreateUser {
                username: "admin".to_string(),
                password: "admin".to_string(),
                superuser: true,
                if_not_exists: false,
            }
        );
    }

    #[test]
    fn parse_alter_user_statement() {
        let parsed = parse_minimal("ALTER USER alice IDENTIFIED BY 'rotated'");
        assert_eq!(
            parsed,
            MinimalStatement::AlterUser {
                username: "alice".to_string(),
                password: "rotated".to_string(),
                if_exists: false,
            }
        );
    }

    #[test]
    fn parse_alter_user_if_exists_statement() {
        let parsed = parse_minimal("ALTER USER IF EXISTS alice IDENTIFIED BY 'rotated'");
        assert_eq!(
            parsed,
            MinimalStatement::AlterUser {
                username: "alice".to_string(),
                password: "rotated".to_string(),
                if_exists: true,
            }
        );
    }

    #[test]
    fn parse_alter_table_add_column_statement() {
        let parsed =
            parse_minimal("ALTER TABLE demo.users ADD COLUMN age INT NOT NULL DEFAULT 0");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: Some("demo".to_string()),
                    name: "users".to_string(),
                },
                action: AlterTableAction::AddColumn {
                    column: ColumnSpec {
                        name: "age".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
                        default_value: None,
                        primary_key: false,
                        auto_increment: false,
                        unique: false,
                    },
                    default_value: Some("0".to_string()),
                    position: None,
                },
            }
        );
    }

    #[test]
    fn parse_alter_table_modify_column_statement() {
        let parsed = parse_minimal("ALTER TABLE users MODIFY COLUMN age BIGINT NOT NULL");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                action: AlterTableAction::ModifyColumn {
                    column: ColumnSpec {
                        name: "age".to_string(),
                        data_type: "BIGINT".to_string(),
                        nullable: false,
                        default_value: None,
                        primary_key: false,
                        auto_increment: false,
                        unique: false,
                    },
                    position: None,
                },
            }
        );
    }

    #[test]
    fn parse_alter_table_change_column_statement() {
        let parsed = parse_minimal("ALTER TABLE users CHANGE COLUMN age years BIGINT");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                action: AlterTableAction::ChangeColumn {
                    old_name: "age".to_string(),
                    column: ColumnSpec {
                        name: "years".to_string(),
                        data_type: "BIGINT".to_string(),
                        nullable: true,
                        default_value: None,
                        primary_key: false,
                        auto_increment: false,
                        unique: false,
                    },
                    position: None,
                },
            }
        );
    }

    #[test]
    fn parse_alter_table_add_index_statement() {
        let parsed = parse_minimal("ALTER TABLE users ADD INDEX idx_users_name (name)");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                action: AlterTableAction::AddIndex {
                    name: "idx_users_name".to_string(),
                    columns: vec!["name".to_string()],
                    unique: false,
                },
            }
        );
    }

    #[test]
    fn parse_alter_table_add_unique_index_statement() {
        let parsed = parse_minimal("ALTER TABLE users ADD UNIQUE INDEX idx_users_id (id)");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                action: AlterTableAction::AddIndex {
                    name: "idx_users_id".to_string(),
                    columns: vec!["id".to_string()],
                    unique: true,
                },
            }
        );
    }

    #[test]
    fn parse_alter_table_add_primary_key_statement() {
        let parsed = parse_minimal("ALTER TABLE users ADD PRIMARY KEY (id, tenant_id)");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                action: AlterTableAction::AddPrimaryKey {
                    columns: vec!["id".to_string(), "tenant_id".to_string()],
                },
            }
        );
    }

    #[test]
    fn parse_alter_table_drop_index_statement() {
        let parsed = parse_minimal("ALTER TABLE users DROP INDEX idx_users_name");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                action: AlterTableAction::DropIndex {
                    name: "idx_users_name".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_alter_table_drop_primary_key_statement() {
        let parsed = parse_minimal("ALTER TABLE users DROP PRIMARY KEY");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                action: AlterTableAction::DropPrimaryKey,
            }
        );
    }

    #[test]
    fn parse_alter_table_set_column_default_statement() {
        let parsed = parse_minimal("ALTER TABLE users ALTER COLUMN age SET DEFAULT 18");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                action: AlterTableAction::SetColumnDefault {
                    column_name: "age".to_string(),
                    default_value: "18".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_alter_table_drop_column_default_statement() {
        let parsed = parse_minimal("ALTER TABLE users ALTER COLUMN age DROP DEFAULT");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                action: AlterTableAction::DropColumnDefault {
                    column_name: "age".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_alter_table_drop_column_statement() {
        let parsed = parse_minimal("ALTER TABLE users DROP COLUMN age");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                action: AlterTableAction::DropColumn {
                    column_name: "age".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_alter_table_rename_column_statement() {
        let parsed = parse_minimal("ALTER TABLE users RENAME COLUMN age TO years");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                action: AlterTableAction::RenameColumn {
                    old_name: "age".to_string(),
                    new_name: "years".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_alter_table_rename_statement() {
        let parsed = parse_minimal("ALTER TABLE users RENAME TO archive.users_2026");
        assert_eq!(
            parsed,
            MinimalStatement::AlterTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                action: AlterTableAction::RenameTo {
                    new_name: ObjectName {
                        schema: Some("archive".to_string()),
                        name: "users_2026".to_string(),
                    },
                },
            }
        );
    }

    #[test]
    fn parse_rename_table_statement() {
        let parsed = parse_minimal("RENAME TABLE users TO archive.users_2026");
        assert_eq!(
            parsed,
            MinimalStatement::RenameTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                new_name: ObjectName {
                    schema: Some("archive".to_string()),
                    name: "users_2026".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_backup_statement() {
        let parsed = parse_minimal("BACKUP TO './var/backup.toml'");
        assert_eq!(
            parsed,
            MinimalStatement::BackupTo {
                path: "./var/backup.toml".to_string(),
            }
        );
    }

    #[test]
    fn parse_restore_statement() {
        let parsed = parse_minimal("RESTORE FROM './var/backup.toml'");
        assert_eq!(
            parsed,
            MinimalStatement::RestoreFrom {
                path: "./var/backup.toml".to_string(),
            }
        );
    }

    #[test]
    fn parse_inspect_backup_statement() {
        let parsed = parse_minimal("SHOW BACKUP './var/backup.toml'");
        assert_eq!(
            parsed,
            MinimalStatement::InspectBackup {
                path: "./var/backup.toml".to_string(),
            }
        );
    }

    #[test]
    fn parse_drop_user_statement() {
        let parsed = parse_minimal("DROP USER 'alice'");
        assert_eq!(
            parsed,
            MinimalStatement::DropUser {
                username: "alice".to_string(),
                if_exists: false,
            }
        );
    }

    #[test]
    fn parse_drop_user_if_exists_statement() {
        let parsed = parse_minimal("DROP USER IF EXISTS 'alice'");
        assert_eq!(
            parsed,
            MinimalStatement::DropUser {
                username: "alice".to_string(),
                if_exists: true,
            }
        );
    }

    #[test]
    fn parse_create_table_statement() {
        let parsed = parse_minimal("CREATE TABLE demo.users (id INT NOT NULL, name TEXT)");
        assert_eq!(
            parsed,
            MinimalStatement::CreateTable {
                name: ObjectName {
                    schema: Some("demo".to_string()),
                    name: "users".to_string(),
                },
                if_not_exists: false,
                primary_key_columns: vec![],
                indexes: vec![],
                columns: vec![
                    ColumnSpec {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
                        default_value: None,
                        primary_key: false,
                        auto_increment: false,
                        unique: false,
                    },
                    ColumnSpec {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: true,
                        default_value: None,
                        primary_key: false,
                        auto_increment: false,
                        unique: false,
                    },
                ],
                partition: None,
            }
        );
    }

    #[test]
    fn parse_create_table_if_not_exists_statement() {
        let parsed = parse_minimal("CREATE TABLE IF NOT EXISTS users (id INT NOT NULL)");
        assert_eq!(
            parsed,
            MinimalStatement::CreateTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                if_not_exists: true,
                primary_key_columns: vec![],
                indexes: vec![],
                columns: vec![ColumnSpec {
                    name: "id".to_string(),
                    data_type: "INT".to_string(),
                    nullable: false,
                    default_value: None,
                    primary_key: false,
                    auto_increment: false,
                    unique: false,
                }],
                partition: None,
            }
        );
    }

    #[test]
    fn parse_create_table_like_statement() {
        let parsed = parse_minimal("CREATE TABLE archive.users LIKE prod.users");
        assert_eq!(
            parsed,
            MinimalStatement::CreateTableLike {
                name: ObjectName {
                    schema: Some("archive".to_string()),
                    name: "users".to_string(),
                },
                if_not_exists: false,
                source: ObjectName {
                    schema: Some("prod".to_string()),
                    name: "users".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_create_table_column_default_statement() {
        let parsed =
            parse_minimal("CREATE TABLE users (id INT NOT NULL DEFAULT 0, name TEXT DEFAULT 'unknown')");
        assert_eq!(
            parsed,
            MinimalStatement::CreateTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                if_not_exists: false,
                primary_key_columns: vec![],
                indexes: vec![],
                columns: vec![
                    ColumnSpec {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
                        default_value: Some("0".to_string()),
                        primary_key: false,
                        auto_increment: false,
                        unique: false,
                    },
                    ColumnSpec {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: true,
                        default_value: Some("unknown".to_string()),
                        primary_key: false,
                        auto_increment: false,
                        unique: false,
                    },
                ],
                partition: None,
            }
        );
    }

    #[test]
    fn parse_create_table_primary_key_statement() {
        let parsed = parse_minimal("CREATE TABLE users (id INT PRIMARY KEY, name TEXT)");
        assert_eq!(
            parsed,
            MinimalStatement::CreateTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                if_not_exists: false,
                primary_key_columns: vec![],
                indexes: vec![],
                columns: vec![
                    ColumnSpec {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
                        default_value: None,
                        primary_key: true,
                        auto_increment: false,
                        unique: false,
                    },
                    ColumnSpec {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: true,
                        default_value: None,
                        primary_key: false,
                        auto_increment: false,
                        unique: false,
                    },
                ],
                partition: None,
            }
        );
    }

    #[test]
    fn parse_create_table_table_level_primary_key_statement() {
        let parsed = parse_minimal("CREATE TABLE users (id INT NOT NULL, tenant_id INT NOT NULL, PRIMARY KEY (id, tenant_id))");
        assert_eq!(
            parsed,
            MinimalStatement::CreateTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                if_not_exists: false,
                indexes: vec![],
                columns: vec![
                    ColumnSpec {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
                        default_value: None,
                        primary_key: false,
                        auto_increment: false,
                        unique: false,
                    },
                    ColumnSpec {
                        name: "tenant_id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
                        default_value: None,
                        primary_key: false,
                        auto_increment: false,
                        unique: false,
                    },
                ],
                primary_key_columns: vec!["id".to_string(), "tenant_id".to_string()],
                partition: None,
            }
        );
    }

    #[test]
    fn parse_create_table_with_unique_key_and_index_statement() {
        let parsed = parse_minimal(
            "CREATE TABLE users (id INT NOT NULL, email TEXT, UNIQUE KEY uk_users_id (id), KEY idx_users_email (email))",
        );
        assert_eq!(
            parsed,
            MinimalStatement::CreateTable {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                if_not_exists: false,
                columns: vec![
                    ColumnSpec {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
                        default_value: None,
                        primary_key: false,
                        auto_increment: false,
                        unique: false,
                    },
                    ColumnSpec {
                        name: "email".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: true,
                        default_value: None,
                        primary_key: false,
                        auto_increment: false,
                        unique: false,
                    },
                ],
                primary_key_columns: vec![],
                indexes: vec![
                    CreateTableIndexSpec {
                        name: "uk_users_id".to_string(),
                        columns: vec!["id".to_string()],
                        unique: true,
                        fulltext: false,
                    },
                    CreateTableIndexSpec {
                        name: "idx_users_email".to_string(),
                        columns: vec!["email".to_string()],
                        unique: false,
                        fulltext: false,
                    },
                ],
                partition: None,
            }
        );
    }

    #[test]
    fn parse_drop_table_statement() {
        let parsed = parse_minimal("DROP TABLE demo.users");
        assert_eq!(
            parsed,
            MinimalStatement::DropTable {
                name: ObjectName {
                    schema: Some("demo".to_string()),
                    name: "users".to_string(),
                },
                if_exists: false,
            }
        );
    }

    #[test]
    fn parse_drop_table_if_exists_statement() {
        let parsed = parse_minimal("DROP TABLE IF EXISTS demo.users");
        assert_eq!(
            parsed,
            MinimalStatement::DropTable {
                name: ObjectName {
                    schema: Some("demo".to_string()),
                    name: "users".to_string(),
                },
                if_exists: true,
            }
        );
    }

    #[test]
    fn parse_truncate_table_statement() {
        let parsed = parse_minimal("TRUNCATE TABLE demo.users");
        assert_eq!(
            parsed,
            MinimalStatement::TruncateTable {
                name: ObjectName {
                    schema: Some("demo".to_string()),
                    name: "users".to_string(),
                },
            }
        );
    }

    #[test]
    fn parse_create_index_statement() {
        let parsed = parse_minimal("CREATE INDEX idx_users_name ON demo.users (name)");
        assert_eq!(
            parsed,
            MinimalStatement::CreateIndex {
                name: "idx_users_name".to_string(),
                table: ObjectName {
                    schema: Some("demo".to_string()),
                    name: "users".to_string(),
                },
                columns: vec!["name".to_string()],
                unique: false,
                if_not_exists: false,
            }
        );
    }

    #[test]
    fn parse_create_index_if_not_exists_statement() {
        let parsed = parse_minimal("CREATE INDEX IF NOT EXISTS idx_users_name ON users (name)");
        assert_eq!(
            parsed,
            MinimalStatement::CreateIndex {
                name: "idx_users_name".to_string(),
                table: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                columns: vec!["name".to_string()],
                unique: false,
                if_not_exists: true,
            }
        );
    }

    #[test]
    fn parse_create_unique_index_statement() {
        let parsed = parse_minimal("CREATE UNIQUE INDEX idx_users_id ON users (id)");
        assert_eq!(
            parsed,
            MinimalStatement::CreateIndex {
                name: "idx_users_id".to_string(),
                table: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                columns: vec!["id".to_string()],
                unique: true,
                if_not_exists: false,
            }
        );
    }

    #[test]
    fn parse_drop_index_statement() {
        let parsed = parse_minimal("DROP INDEX idx_users_name ON users");
        assert_eq!(
            parsed,
            MinimalStatement::DropIndex {
                name: "idx_users_name".to_string(),
                table: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                if_exists: false,
            }
        );
    }

    #[test]
    fn parse_drop_index_if_exists_statement() {
        let parsed = parse_minimal("DROP INDEX IF EXISTS idx_users_name ON users");
        assert_eq!(
            parsed,
            MinimalStatement::DropIndex {
                name: "idx_users_name".to_string(),
                table: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                if_exists: true,
            }
        );
    }

    #[test]
    fn parse_insert_statement() {
        let parsed = parse_minimal("INSERT INTO users VALUES (1, 'alice')");
        assert_eq!(
            parsed,
            MinimalStatement::InsertInto {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                replace: false,
                ignore: false,
                columns: None,
                rows: vec![vec!["1".to_string(), "alice".to_string()]],
                on_duplicate_assignments: vec![],
            }
        );
    }

    #[test]
    fn parse_insert_ignore_statement() {
        let parsed = parse_minimal("INSERT IGNORE INTO users VALUES (1, 'alice')");
        assert_eq!(
            parsed,
            MinimalStatement::InsertInto {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                replace: false,
                ignore: true,
                columns: None,
                rows: vec![vec!["1".to_string(), "alice".to_string()]],
                on_duplicate_assignments: vec![],
            }
        );
    }

    #[test]
    fn parse_insert_statement_with_column_list() {
        let parsed = parse_minimal("INSERT INTO users (name, id) VALUES ('alice', 1)");
        assert_eq!(
            parsed,
            MinimalStatement::InsertInto {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                replace: false,
                ignore: false,
                columns: Some(vec!["name".to_string(), "id".to_string()]),
                rows: vec![vec!["alice".to_string(), "1".to_string()]],
                on_duplicate_assignments: vec![],
            }
        );
    }

    #[test]
    fn parse_insert_statement_with_multiple_rows() {
        let parsed = parse_minimal("INSERT INTO users VALUES (1, 'alice'), (2, 'bob')");
        assert_eq!(
            parsed,
            MinimalStatement::InsertInto {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                replace: false,
                ignore: false,
                columns: None,
                rows: vec![
                    vec!["1".to_string(), "alice".to_string()],
                    vec!["2".to_string(), "bob".to_string()],
                ],
                on_duplicate_assignments: vec![],
            }
        );
    }

    #[test]
    fn parse_insert_on_duplicate_key_update_statement() {
        let parsed = parse_minimal(
            "INSERT INTO users VALUES (1, 'alice') ON DUPLICATE KEY UPDATE name = 'bob'",
        );
        assert_eq!(
            parsed,
            MinimalStatement::InsertInto {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                replace: false,
                ignore: false,
                columns: None,
                rows: vec![vec!["1".to_string(), "alice".to_string()]],
                on_duplicate_assignments: vec![Assignment {
                    column: "name".to_string(),
                    value: "bob".to_string(),
                }],
            }
        );
    }

    #[test]
    fn parse_replace_into_statement() {
        let parsed = parse_minimal("REPLACE INTO users VALUES (1, 'alice')");
        assert_eq!(
            parsed,
            MinimalStatement::InsertInto {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                replace: true,
                ignore: false,
                columns: None,
                rows: vec![vec!["1".to_string(), "alice".to_string()]],
                on_duplicate_assignments: vec![],
            }
        );
    }

    #[test]
    fn parse_select_all_statement() {
        let parsed = parse_minimal("SELECT * FROM `users`");
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: Vec::new(),
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_inner_join_statement() {
        let parsed = parse_minimal(
            "SELECT users.id, orders.total FROM users INNER JOIN orders ON users.id = orders.user_id WHERE orders.total >= 10 ORDER BY orders.total DESC LIMIT 5",
        );
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: vec![
                    SelectProjection {
                        position: 0,
                        name: "users.id".to_string(),
                        alias: None,
                        expr: None,
                    },
                    SelectProjection {
                        position: 1,
                        name: "orders.total".to_string(),
                        alias: None,
                        expr: None,
                    },
                ],
                aggregates: Vec::new(),
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![SelectJoin {
                    name: ObjectName {
                        schema: None,
                        name: "orders".to_string(),
                    },
                    alias: None,
                    join_type: SelectJoinType::Inner,
                    left_column: "users.id".to_string(),
                    right_column: "orders.user_id".to_string(),
                }],
                predicates: vec![Predicate {
                    column: "orders.total".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "10".to_string(),
                }],
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: vec![OrderBy {
                    column: "orders.total".to_string(),
                    descending: true,
                }],
                limit: Some(5),
            }
        );
    }

    #[test]
    fn parse_select_left_join_statement() {
        let parsed = parse_minimal(
            "SELECT users.id, orders.total FROM users LEFT JOIN orders ON users.id = orders.user_id ORDER BY users.id ASC LIMIT 5",
        );
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: vec![
                    SelectProjection {
                        position: 0,
                        name: "users.id".to_string(),
                        alias: None,
                        expr: None,
                    },
                    SelectProjection {
                        position: 1,
                        name: "orders.total".to_string(),
                        alias: None,
                        expr: None,
                    },
                ],
                aggregates: Vec::new(),
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![SelectJoin {
                    name: ObjectName {
                        schema: None,
                        name: "orders".to_string(),
                    },
                    alias: None,
                    join_type: SelectJoinType::Left,
                    left_column: "users.id".to_string(),
                    right_column: "orders.user_id".to_string(),
                }],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: vec![OrderBy {
                    column: "users.id".to_string(),
                    descending: false,
                }],
                limit: Some(5),
            }
        );
    }

    #[test]
    fn parse_select_with_is_null_predicate() {
        let parsed = parse_minimal(
            "SELECT users.id, orders.total FROM users LEFT JOIN orders ON users.id = orders.user_id WHERE orders.total IS NULL",
        );
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: vec![
                    SelectProjection {
                        position: 0,
                        name: "users.id".to_string(),
                        alias: None,
                        expr: None,
                    },
                    SelectProjection {
                        position: 1,
                        name: "orders.total".to_string(),
                        alias: None,
                        expr: None,
                    },
                ],
                aggregates: Vec::new(),
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![SelectJoin {
                    name: ObjectName {
                        schema: None,
                        name: "orders".to_string(),
                    },
                    alias: None,
                    join_type: SelectJoinType::Left,
                    left_column: "users.id".to_string(),
                    right_column: "orders.user_id".to_string(),
                }],
                predicates: vec![Predicate {
                    column: "orders.total".to_string(),
                    operator: PredicateOperator::IsNull,
                    value: "\0".to_string(),
                }],
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_all_statement_with_where() {
        let parsed = parse_minimal("SELECT * FROM users WHERE id = 1");
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: Vec::new(),
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: vec![Predicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "1".to_string(),
                }],
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_with_like_predicate() {
        let parsed = parse_minimal("SELECT * FROM users WHERE name LIKE 'ali%'");
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: Vec::new(),
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: vec![Predicate {
                    column: "name".to_string(),
                    operator: PredicateOperator::Like,
                    value: "ali%".to_string(),
                }],
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_with_range_predicate() {
        let parsed = parse_minimal("SELECT * FROM users WHERE id >= 10");
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: Vec::new(),
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: vec![Predicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "10".to_string(),
                }],
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_with_and_predicates() {
        let parsed = parse_minimal("SELECT * FROM users WHERE tenant_id = 7 AND user_id = 42");
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: Vec::new(),
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: vec![
                    Predicate {
                        column: "tenant_id".to_string(),
                        operator: PredicateOperator::Eq,
                        value: "7".to_string(),
                    },
                    Predicate {
                        column: "user_id".to_string(),
                        operator: PredicateOperator::Eq,
                        value: "42".to_string(),
                    },
                ],
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_with_order_by_and_limit() {
        let parsed = parse_minimal("SELECT * FROM users ORDER BY id DESC LIMIT 10");
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: Vec::new(),
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: vec![OrderBy {
                    column: "id".to_string(),
                    descending: true,
                }],
                limit: Some(10),
            }
        );
    }

    #[test]
    fn parse_select_with_where_order_by_and_limit() {
        let parsed = parse_minimal(
            "SELECT * FROM users WHERE tenant_id = 7 ORDER BY created_at ASC, id DESC LIMIT 5",
        );
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: Vec::new(),
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: vec![Predicate {
                    column: "tenant_id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "7".to_string(),
                }],
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: vec![
                    OrderBy {
                        column: "created_at".to_string(),
                        descending: false,
                    },
                    OrderBy {
                        column: "id".to_string(),
                        descending: true,
                    },
                ],
                limit: Some(5),
            }
        );
    }

    #[test]
    fn parse_select_specific_columns() {
        let parsed = parse_minimal("SELECT id, name FROM users");
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: vec![
                    SelectProjection {
                        position: 0,
                        name: "id".to_string(),
                        alias: None,
                        expr: None,
                    },
                    SelectProjection {
                        position: 1,
                        name: "name".to_string(),
                        alias: None,
                        expr: None,
                    },
                ],
                aggregates: Vec::new(),
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_specific_columns_with_filters_and_order() {
        let parsed = parse_minimal(
            "SELECT name FROM users WHERE tenant_id = 7 ORDER BY created_at DESC LIMIT 3",
        );
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: vec![SelectProjection {
                    position: 0,
                    name: "name".to_string(),
                    alias: None,
                    expr: None,
                }],
                aggregates: Vec::new(),
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: vec![Predicate {
                    column: "tenant_id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "7".to_string(),
                }],
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: vec![OrderBy {
                    column: "created_at".to_string(),
                    descending: true,
                }],
                limit: Some(3),
            }
        );
    }

    #[test]
    fn parse_select_count_star() {
        let parsed = parse_minimal("SELECT COUNT(*) FROM users");
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: vec![SelectAggregateItem {
                    position: 0,
                    aggregate: SelectAggregate::CountAll,
                    alias: None,
                }],
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_count_star_with_where() {
        let parsed = parse_minimal("SELECT COUNT(*) FROM users WHERE id >= 2");
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: vec![SelectAggregateItem {
                    position: 0,
                    aggregate: SelectAggregate::CountAll,
                    alias: None,
                }],
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: vec![Predicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "2".to_string(),
                }],
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_count_column() {
        let parsed = parse_minimal("SELECT COUNT(name) FROM users WHERE id >= 2");
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: vec![SelectAggregateItem {
                    position: 0,
                    aggregate: SelectAggregate::CountColumn("name".to_string()),
                    alias: None,
                }],
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: vec![Predicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "2".to_string(),
                }],
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_min_and_max() {
        let min_parsed = parse_minimal("SELECT MIN(id) FROM users");
        assert_eq!(
            min_parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: vec![SelectAggregateItem {
                    position: 0,
                    aggregate: SelectAggregate::Min("id".to_string()),
                    alias: None,
                }],
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );

        let max_parsed = parse_minimal("SELECT MAX(name) FROM users");
        assert_eq!(
            max_parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: vec![SelectAggregateItem {
                    position: 0,
                    aggregate: SelectAggregate::Max("name".to_string()),
                    alias: None,
                }],
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_sum_and_avg() {
        let sum_parsed = parse_minimal("SELECT SUM(id) FROM users");
        assert_eq!(
            sum_parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: vec![SelectAggregateItem {
                    position: 0,
                    aggregate: SelectAggregate::Sum("id".to_string()),
                    alias: None,
                }],
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );

        let avg_parsed = parse_minimal("SELECT AVG(id) FROM users WHERE id >= 2");
        assert_eq!(
            avg_parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: vec![SelectAggregateItem {
                    position: 0,
                    aggregate: SelectAggregate::Avg("id".to_string()),
                    alias: None,
                }],
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: vec![Predicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "2".to_string(),
                }],
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_group_by_with_count() {
        let parsed = parse_minimal(
            "SELECT name, COUNT(*) FROM users WHERE id >= 2 GROUP BY name ORDER BY COUNT(*) DESC LIMIT 3",
        );
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: vec![SelectProjection {
                    position: 0,
                    name: "name".to_string(),
                    alias: None,
                    expr: None,
                }],
                aggregates: vec![SelectAggregateItem {
                    position: 1,
                    aggregate: SelectAggregate::CountAll,
                    alias: None,
                }],
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: vec![Predicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "2".to_string(),
                }],
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: vec!["name".to_string()],
                having: Vec::new(),
                order_by: vec![OrderBy {
                    column: "COUNT(*)".to_string(),
                    descending: true,
                }],
                limit: Some(3),
            }
        );
    }

    #[test]
    fn parse_select_group_by_with_sum() {
        let parsed = parse_minimal("SELECT tenant_id, SUM(amount) FROM payments GROUP BY tenant_id");
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: vec![SelectProjection {
                    position: 0,
                    name: "tenant_id".to_string(),
                    alias: None,
                    expr: None,
                }],
                aggregates: vec![SelectAggregateItem {
                    position: 1,
                    aggregate: SelectAggregate::Sum("amount".to_string()),
                    alias: None,
                }],
                name: ObjectName {
                    schema: None,
                    name: "payments".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: vec!["tenant_id".to_string()],
                having: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_multiple_aggregates_with_having() {
        let parsed = parse_minimal(
            "SELECT name, COUNT(*), SUM(id) FROM users GROUP BY name HAVING COUNT(*) >= 2 AND SUM(id) > 4 ORDER BY SUM(id) DESC LIMIT 3",
        );
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: vec![SelectProjection {
                    position: 0,
                    name: "name".to_string(),
                    alias: None,
                    expr: None,
                }],
                aggregates: vec![
                    SelectAggregateItem {
                        position: 1,
                        aggregate: SelectAggregate::CountAll,
                        alias: None,
                    },
                    SelectAggregateItem {
                        position: 2,
                        aggregate: SelectAggregate::Sum("id".to_string()),
                        alias: None,
                    },
                ],
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: vec!["name".to_string()],
                having: vec![
                    Predicate {
                        column: "COUNT(*)".to_string(),
                        operator: PredicateOperator::Gte,
                        value: "2".to_string(),
                    },
                    Predicate {
                        column: "SUM(id)".to_string(),
                        operator: PredicateOperator::Gt,
                        value: "4".to_string(),
                    },
                ],
                order_by: vec![OrderBy {
                    column: "SUM(id)".to_string(),
                    descending: true,
                }],
                limit: Some(3),
            }
        );
    }

    #[test]
    fn parse_select_scalar_multiple_aggregates_with_having() {
        let parsed = parse_minimal(
            "SELECT COUNT(*), SUM(id), AVG(id) FROM users HAVING COUNT(*) >= 1",
        );
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: Vec::new(),
                aggregates: vec![
                    SelectAggregateItem {
                        position: 0,
                        aggregate: SelectAggregate::CountAll,
                        alias: None,
                    },
                    SelectAggregateItem {
                        position: 1,
                        aggregate: SelectAggregate::Sum("id".to_string()),
                        alias: None,
                    },
                    SelectAggregateItem {
                        position: 2,
                        aggregate: SelectAggregate::Avg("id".to_string()),
                        alias: None,
                    },
                ],
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: Vec::new(),
                having: vec![Predicate {
                    column: "COUNT(*)".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "1".to_string(),
                }],
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_select_aliases_for_order_by_and_having() {
        let parsed = parse_minimal(
            "SELECT name AS user_name, COUNT(*) AS total, SUM(id) AS total_id FROM users GROUP BY name HAVING total >= 2 ORDER BY total_id DESC LIMIT 2",
        );
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: vec![SelectProjection {
                    position: 0,
                    name: "name".to_string(),
                    alias: Some("user_name".to_string()),
                    expr: None,
                }],
                aggregates: vec![
                    SelectAggregateItem {
                        position: 1,
                        aggregate: SelectAggregate::CountAll,
                        alias: Some("total".to_string()),
                    },
                    SelectAggregateItem {
                        position: 2,
                        aggregate: SelectAggregate::Sum("id".to_string()),
                        alias: Some("total_id".to_string()),
                    },
                ],
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: vec!["name".to_string()],
                having: vec![Predicate {
                    column: "total".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "2".to_string(),
                }],
                order_by: vec![OrderBy {
                    column: "total_id".to_string(),
                    descending: true,
                }],
                limit: Some(2),
            }
        );
    }

    #[test]
    fn parse_select_group_by_aliases() {
        let parsed = parse_minimal(
            "SELECT tenant_id AS tenant, status AS state, COUNT(*) AS total FROM payments GROUP BY tenant, state HAVING total >= 2 ORDER BY total DESC LIMIT 3",
        );
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: vec![
                    SelectProjection {
                        position: 0,
                        name: "tenant_id".to_string(),
                        alias: Some("tenant".to_string()),
                        expr: None,
                    },
                    SelectProjection {
                        position: 1,
                        name: "status".to_string(),
                        alias: Some("state".to_string()),
                        expr: None,
                    },
                ],
                aggregates: vec![SelectAggregateItem {
                    position: 2,
                    aggregate: SelectAggregate::CountAll,
                    alias: Some("total".to_string()),
                }],
                name: ObjectName {
                    schema: None,
                    name: "payments".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: vec!["tenant".to_string(), "state".to_string()],
                having: vec![Predicate {
                    column: "total".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "2".to_string(),
                }],
                order_by: vec![OrderBy {
                    column: "total".to_string(),
                    descending: true,
                }],
                limit: Some(3),
            }
        );
    }

    #[test]
    fn parse_select_group_by_with_aggregate_before_projection() {
        let parsed = parse_minimal(
            "SELECT COUNT(*) AS total, name FROM users GROUP BY name ORDER BY total DESC LIMIT 2",
        );
        assert_eq!(
            parsed,
            MinimalStatement::SelectAllFrom {
                distinct: false,
                selected_columns: vec![SelectProjection {
                    position: 1,
                    name: "name".to_string(),
                    alias: None,
                    expr: None,
                }],
                aggregates: vec![SelectAggregateItem {
                    position: 0,
                    aggregate: SelectAggregate::CountAll,
                    alias: Some("total".to_string()),
                }],
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                base_alias: None,
                joins: vec![],
                predicates: Vec::new(),
                subquery_predicates: vec![],
or_groups: vec![],
                group_by: vec!["name".to_string()],
                having: Vec::new(),
                order_by: vec![OrderBy {
                    column: "total".to_string(),
                    descending: true,
                }],
                limit: Some(2),
            }
        );
    }

    #[test]
    fn parse_update_statement() {
        let parsed = parse_minimal("UPDATE users SET name = 'robert' WHERE id = 2");
        assert_eq!(
            parsed,
            MinimalStatement::Update {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                assignments: vec![Assignment {
                    column: "name".to_string(),
                    value: "robert".to_string(),
                }],
                predicates: vec![Predicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "2".to_string(),
                }],
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_delete_statement() {
        let parsed = parse_minimal("DELETE FROM users WHERE id = 1");
        assert_eq!(
            parsed,
            MinimalStatement::DeleteFrom {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                predicates: vec![Predicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "1".to_string(),
                }],
                subquery_predicates: vec![],
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_update_statement_with_and_predicates() {
        let parsed = parse_minimal("UPDATE users SET name = 'robert' WHERE tenant_id = 7 AND id = 2");
        assert_eq!(
            parsed,
            MinimalStatement::Update {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                assignments: vec![Assignment {
                    column: "name".to_string(),
                    value: "robert".to_string(),
                }],
                predicates: vec![
                    Predicate {
                        column: "tenant_id".to_string(),
                        operator: PredicateOperator::Eq,
                        value: "7".to_string(),
                    },
                    Predicate {
                        column: "id".to_string(),
                        operator: PredicateOperator::Eq,
                        value: "2".to_string(),
                    },
                ],
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_update_statement_with_is_not_null_predicate() {
        let parsed = parse_minimal("UPDATE users SET name = 'robert' WHERE name IS NOT NULL");
        assert_eq!(
            parsed,
            MinimalStatement::Update {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                assignments: vec![Assignment {
                    column: "name".to_string(),
                    value: "robert".to_string(),
                }],
                predicates: vec![Predicate {
                    column: "name".to_string(),
                    operator: PredicateOperator::IsNotNull,
                    value: "\0".to_string(),
                }],
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_delete_statement_with_and_predicates() {
        let parsed = parse_minimal("DELETE FROM users WHERE tenant_id = 7 AND id = 1");
        assert_eq!(
            parsed,
            MinimalStatement::DeleteFrom {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                predicates: vec![
                    Predicate {
                        column: "tenant_id".to_string(),
                        operator: PredicateOperator::Eq,
                        value: "7".to_string(),
                    },
                    Predicate {
                        column: "id".to_string(),
                        operator: PredicateOperator::Eq,
                        value: "1".to_string(),
                    },
                ],
                subquery_predicates: vec![],
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_delete_statement_with_is_not_null_predicate() {
        let parsed = parse_minimal("DELETE FROM users WHERE name IS NOT NULL");
        assert_eq!(
            parsed,
            MinimalStatement::DeleteFrom {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                predicates: vec![Predicate {
                    column: "name".to_string(),
                    operator: PredicateOperator::IsNotNull,
                    value: "\0".to_string(),
                }],
                subquery_predicates: vec![],
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_update_statement_with_limit() {
        let parsed = parse_minimal("UPDATE users SET name = 'robert' WHERE tenant_id = 7 LIMIT 1");
        assert_eq!(
            parsed,
            MinimalStatement::Update {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                assignments: vec![Assignment {
                    column: "name".to_string(),
                    value: "robert".to_string(),
                }],
                predicates: vec![Predicate {
                    column: "tenant_id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "7".to_string(),
                }],
                order_by: Vec::new(),
                limit: Some(1),
            }
        );
    }

    #[test]
    fn parse_delete_statement_with_limit() {
        let parsed = parse_minimal("DELETE FROM users WHERE tenant_id = 7 LIMIT 2");
        assert_eq!(
            parsed,
            MinimalStatement::DeleteFrom {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                predicates: vec![Predicate {
                    column: "tenant_id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "7".to_string(),
                }],
                subquery_predicates: vec![],
                order_by: Vec::new(),
                limit: Some(2),
            }
        );
    }

    #[test]
    fn parse_transaction_statements() {
        assert_eq!(parse_minimal("BEGIN"), MinimalStatement::Begin);
        assert_eq!(parse_minimal("COMMIT"), MinimalStatement::Commit);
        assert_eq!(parse_minimal("ROLLBACK"), MinimalStatement::Rollback);
        assert_eq!(
            parse_minimal("SAVEPOINT tx_1"),
            MinimalStatement::Savepoint {
                name: "tx_1".to_string()
            }
        );
        assert_eq!(
            parse_minimal("ROLLBACK TO SAVEPOINT tx_1"),
            MinimalStatement::RollbackToSavepoint {
                name: "tx_1".to_string()
            }
        );
        assert_eq!(
            parse_minimal("RELEASE SAVEPOINT tx_1"),
            MinimalStatement::ReleaseSavepoint {
                name: "tx_1".to_string()
            }
        );
        assert_eq!(parse_minimal("CHECKPOINT"), MinimalStatement::Checkpoint);
    }

    #[test]
    fn parse_update_with_multiple_assignments() {
        let parsed = parse_minimal("UPDATE users SET id = 2, name = 'bob'");
        assert_eq!(
            parsed,
            MinimalStatement::Update {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                assignments: vec![
                    Assignment {
                        column: "id".to_string(),
                        value: "2".to_string(),
                    },
                    Assignment {
                        column: "name".to_string(),
                        value: "bob".to_string(),
                    },
                ],
                predicates: Vec::new(),
                order_by: Vec::new(),
                limit: None,
            }
        );
    }

    #[test]
    fn parse_update_statement_with_order_by_limit() {
        let parsed =
            parse_minimal("UPDATE users SET name = 'robert' WHERE tenant_id = 7 ORDER BY id DESC LIMIT 1");
        assert_eq!(
            parsed,
            MinimalStatement::Update {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                assignments: vec![Assignment {
                    column: "name".to_string(),
                    value: "robert".to_string(),
                }],
                predicates: vec![Predicate {
                    column: "tenant_id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "7".to_string(),
                }],
                order_by: vec![OrderBy {
                    column: "id".to_string(),
                    descending: true,
                }],
                limit: Some(1),
            }
        );
    }

    #[test]
    fn parse_delete_statement_with_order_by_limit() {
        let parsed = parse_minimal("DELETE FROM users WHERE tenant_id = 7 ORDER BY id DESC LIMIT 2");
        assert_eq!(
            parsed,
            MinimalStatement::DeleteFrom {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                predicates: vec![Predicate {
                    column: "tenant_id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "7".to_string(),
                }],
                subquery_predicates: vec![],
                order_by: vec![OrderBy {
                    column: "id".to_string(),
                    descending: true,
                }],
                limit: Some(2),
            }
        );
    }

    // ── New feature tests: SET variable ─────────────────────────────

    #[test]
    fn parse_set_session_variable() {
        let parsed = parse_minimal("SET SESSION wait_timeout = 28800");
        assert_eq!(
            parsed,
            MinimalStatement::SetVariable {
                scope: SetScope::Session,
                name: "wait_timeout".to_string(),
                value: "28800".to_string(),
            }
        );
    }

    #[test]
    fn parse_set_global_variable() {
        let parsed = parse_minimal("SET GLOBAL max_connections = 200");
        assert_eq!(
            parsed,
            MinimalStatement::SetVariable {
                scope: SetScope::Global,
                name: "max_connections".to_string(),
                value: "200".to_string(),
            }
        );
    }

    #[test]
    fn parse_set_at_at_session_variable() {
        let parsed = parse_minimal("SET @@session.sql_mode = 'STRICT_TRANS_TABLES'");
        assert_eq!(
            parsed,
            MinimalStatement::SetVariable {
                scope: SetScope::Session,
                name: "sql_mode".to_string(),
                value: "STRICT_TRANS_TABLES".to_string(),
            }
        );
    }

    #[test]
    fn parse_set_at_at_global_variable() {
        let parsed = parse_minimal("SET @@global.max_allowed_packet = 67108864");
        assert_eq!(
            parsed,
            MinimalStatement::SetVariable {
                scope: SetScope::Global,
                name: "max_allowed_packet".to_string(),
                value: "67108864".to_string(),
            }
        );
    }

    #[test]
    fn parse_set_autocommit_off() {
        let parsed = parse_minimal("SET autocommit = 0");
        assert_eq!(parsed, MinimalStatement::SetAutocommit { value: false });
    }

    #[test]
    fn parse_set_autocommit_on() {
        let parsed = parse_minimal("SET autocommit = 1");
        assert_eq!(parsed, MinimalStatement::SetAutocommit { value: true });
    }

    // ── New feature tests: SHOW COLLATION / CHARACTER SET ───────────

    #[test]
    fn parse_show_collation() {
        let parsed = parse_minimal("SHOW COLLATION");
        assert_eq!(parsed, MinimalStatement::ShowCollation { like: None });
    }

    #[test]
    fn parse_show_collation_like() {
        let parsed = parse_minimal("SHOW COLLATION LIKE 'utf8%'");
        assert_eq!(
            parsed,
            MinimalStatement::ShowCollation {
                like: Some("utf8%".to_string()),
            }
        );
    }

    #[test]
    fn parse_show_character_set() {
        let parsed = parse_minimal("SHOW CHARACTER SET");
        assert_eq!(parsed, MinimalStatement::ShowCharacterSet { like: None });
    }

    #[test]
    fn parse_show_character_set_like() {
        let parsed = parse_minimal("SHOW CHARACTER SET LIKE 'utf8%'");
        assert_eq!(
            parsed,
            MinimalStatement::ShowCharacterSet {
                like: Some("utf8%".to_string()),
            }
        );
    }

    // ── New feature tests: SHOW FULL TABLES / FULL COLUMNS ─────────

    #[test]
    fn parse_show_full_tables() {
        let parsed = parse_minimal("SHOW FULL TABLES");
        assert_eq!(
            parsed,
            MinimalStatement::ShowFullTables {
                database: None,
                like: None,
                where_table_type: None,
            }
        );
    }

    #[test]
    fn parse_show_full_tables_from_database() {
        let parsed = parse_minimal("SHOW FULL TABLES FROM mydb");
        assert_eq!(
            parsed,
            MinimalStatement::ShowFullTables {
                database: Some("mydb".to_string()),
                like: None,
                where_table_type: None,
            }
        );
    }

    #[test]
    fn parse_show_full_tables_like() {
        let parsed = parse_minimal("SHOW FULL TABLES LIKE 'user%'");
        assert_eq!(
            parsed,
            MinimalStatement::ShowFullTables {
                database: None,
                like: Some("user%".to_string()),
                where_table_type: None,
            }
        );
    }

    #[test]
    fn parse_show_full_columns_from_table() {
        let parsed = parse_minimal("SHOW FULL COLUMNS FROM users");
        assert_eq!(
            parsed,
            MinimalStatement::ShowFullColumns {
                name: ObjectName {
                    schema: None,
                    name: "users".to_string(),
                },
                like: None,
            }
        );
    }

    #[test]
    fn parse_show_full_columns_from_qualified_table() {
        let parsed = parse_minimal("SHOW FULL COLUMNS FROM mydb.users");
        assert_eq!(
            parsed,
            MinimalStatement::ShowFullColumns {
                name: ObjectName {
                    schema: Some("mydb".to_string()),
                    name: "users".to_string(),
                },
                like: None,
            }
        );
    }

    // ── New feature tests: SELECT @@variable ────────────────────────

    #[test]
    fn parse_select_single_system_variable() {
        let parsed = parse_minimal("SELECT @@version_comment");
        assert_eq!(
            parsed,
            MinimalStatement::SelectSystemVariables {
                vars: vec![SystemVariableRef {
                    scope: SetScope::Session,
                    name: "version_comment".to_string(),
                    alias: None,
                }],
            }
        );
    }

    #[test]
    fn parse_select_multiple_system_variables() {
        let parsed = parse_minimal("SELECT @@version, @@max_allowed_packet");
        assert_eq!(
            parsed,
            MinimalStatement::SelectSystemVariables {
                vars: vec![
                    SystemVariableRef {
                        scope: SetScope::Session,
                        name: "version".to_string(),
                        alias: None,
                    },
                    SystemVariableRef {
                        scope: SetScope::Session,
                        name: "max_allowed_packet".to_string(),
                        alias: None,
                    },
                ],
            }
        );
    }

    #[test]
    fn parse_select_system_variable_with_limit() {
        let parsed = parse_minimal("SELECT @@version_comment LIMIT 1");
        assert_eq!(
            parsed,
            MinimalStatement::SelectSystemVariables {
                vars: vec![SystemVariableRef {
                    scope: SetScope::Session,
                    name: "version_comment".to_string(),
                    alias: None,
                }],
            }
        );
    }

    #[test]
    fn parse_select_global_system_variable() {
        let parsed = parse_minimal("SELECT @@global.max_connections");
        assert_eq!(
            parsed,
            MinimalStatement::SelectSystemVariables {
                vars: vec![SystemVariableRef {
                    scope: SetScope::Global,
                    name: "max_connections".to_string(),
                    alias: None,
                }],
            }
        );
    }

    #[test]
    fn parse_in_subquery_predicate() {
        let parsed = parse_minimal(
            "SELECT * FROM orders WHERE user_id IN (SELECT id FROM users WHERE active = '1')",
        );
        match parsed {
            MinimalStatement::SelectAllFrom { subquery_predicates, .. } => {
                assert_eq!(subquery_predicates.len(), 1);
                match &subquery_predicates[0] {
                    SubqueryPredicate::InSubquery { column, negated, sql } => {
                        assert_eq!(column, "user_id");
                        assert!(!negated);
                        assert!(sql.to_ascii_uppercase().starts_with("SELECT"));
                    }
                    _ => panic!("expected InSubquery"),
                }
            }
            _ => panic!("expected SelectAllFrom, got {parsed:?}"),
        }
    }

    #[test]
    fn parse_not_in_subquery_predicate() {
        let parsed = parse_minimal(
            "SELECT * FROM users WHERE id NOT IN (SELECT user_id FROM orders)",
        );
        match parsed {
            MinimalStatement::SelectAllFrom { subquery_predicates, .. } => {
                assert_eq!(subquery_predicates.len(), 1);
                match &subquery_predicates[0] {
                    SubqueryPredicate::InSubquery { column, negated, .. } => {
                        assert_eq!(column, "id");
                        assert!(*negated);
                    }
                    _ => panic!("expected InSubquery"),
                }
            }
            _ => panic!("expected SelectAllFrom, got {parsed:?}"),
        }
    }

    #[test]
    fn parse_exists_subquery_predicate() {
        let parsed = parse_minimal(
            "SELECT * FROM users WHERE EXISTS (SELECT 1 FROM orders WHERE orders.user_id = users.id)",
        );
        match parsed {
            MinimalStatement::SelectAllFrom { subquery_predicates, .. } => {
                assert_eq!(subquery_predicates.len(), 1);
                match &subquery_predicates[0] {
                    SubqueryPredicate::Exists { negated, sql } => {
                        assert!(!negated);
                        assert!(sql.to_ascii_uppercase().contains("SELECT"));
                    }
                    _ => panic!("expected Exists"),
                }
            }
            _ => panic!("expected SelectAllFrom, got {parsed:?}"),
        }
    }

    #[test]
    fn parse_select_with_optimizer_hint_comment() {
        let parsed = parse_minimal("SELECT /*+ BKA(users) */ 1");
        assert_eq!(parsed, MinimalStatement::SelectOne);
    }
}
