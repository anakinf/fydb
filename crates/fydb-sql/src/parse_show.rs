#[allow(unused_imports)]
use super::ast::*;
#[allow(unused_imports)]
use super::parse_util::*;

pub fn parse_explain_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["EXPLAIN"]) {
        return None;
    }
    let inner_sql = sql.get("EXPLAIN".len()..)?.trim();
    if inner_sql.is_empty() {
        return None;
    }
    Some(MinimalStatement::Explain {
        statement: Box::new(super::parse_minimal(inner_sql)),
    })
}

pub fn parse_show_columns_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW"]) {
        return None;
    }
    let rest = sql["SHOW".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    let rest2 = if upper.starts_with("COLUMNS FROM ") || upper.starts_with("COLUMNS IN ") {
        let kw = if upper.starts_with("COLUMNS FROM ") { "COLUMNS FROM " } else { "COLUMNS IN " };
        rest[kw.len()..].trim()
    } else if upper.starts_with("COLUMNS ") {
        rest["COLUMNS ".len()..].trim()
    } else {
        return None;
    };
    let (table_part, like) = split_show_like_clause(rest2)?;
    let name = parse_object_name(table_part)?;
    Some(MinimalStatement::ShowColumns { name, like })
}

pub fn parse_show_databases_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW"]) {
        return None;
    }
    let rest = sql["SHOW".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    if !upper.starts_with("DATABASES") && !upper.starts_with("SCHEMAS") {
        return None;
    }
    let rest2 = if upper.starts_with("DATABASES") {
        rest["DATABASES".len()..].trim()
    } else {
        rest["SCHEMAS".len()..].trim()
    };
    let (_before, like) = split_show_like_clause(rest2)?;
    Some(MinimalStatement::ShowDatabases { like })
}

pub fn parse_show_tables_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW"]) {
        return None;
    }
    let rest = sql["SHOW".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    if !upper.starts_with("TABLES") {
        return None;
    }
    let rest2 = rest["TABLES".len()..].trim();
    let (db_part, like) = split_show_like_clause_with_from(rest2)?;
    Some(MinimalStatement::ShowTables {
        database: if db_part.is_empty() { None } else { Some(strip_identifier_quotes(db_part).trim().to_string()) },
        like,
    })
}

/// Split `[FROM/IN db] [WHERE ...] [LIKE 'pattern']`, returning (db_str, like).
fn split_show_like_clause_with_from(input: &str) -> Option<(&str, Option<String>)> {
    let (db_part, like, _) = split_show_clauses(input)?;
    Some((db_part, like))
}

/// Split `[FROM/IN db] [WHERE Table_type = 'X'] [LIKE 'pattern']`.
/// Returns (db_str, like, where_table_type). where_table_type is (eq, value),
/// where eq=true means '=' and eq=false means '!='.
fn split_show_clauses(input: &str) -> Option<(&str, Option<String>, Option<(bool, String)>)> {
    // Extract LIKE first
    let (before_like, like) = split_show_like_clause(input)?;
    // Extract WHERE clause
    let (before_where, where_table_type) = {
        let upper = before_like.to_ascii_uppercase();
        if let Some(pos) = find_keyword_outside_quotes(&upper, "WHERE") {
            let where_body = before_like[pos + "WHERE".len()..].trim();
            let filter = parse_where_table_type(where_body);
            (before_like[..pos].trim(), filter)
        } else {
            (before_like.trim(), None)
        }
    };
    // Then strip FROM/IN
    let before_upper = before_where.to_ascii_uppercase();
    let db_part = if before_upper.starts_with("FROM ") || before_upper.starts_with("IN ") {
        let skip = if before_upper.starts_with("FROM ") { "FROM ".len() } else { "IN ".len() };
        before_where[skip..].trim()
    } else {
        before_where.trim()
    };
    Some((db_part, like, where_table_type))
}

/// Parse `Table_type = 'VIEW'` or `Table_type != 'VIEW'` or `Table_type <> 'BASE TABLE'`.
fn parse_where_table_type(body: &str) -> Option<(bool, String)> {
    let upper = body.to_ascii_uppercase();
    // Remove backticks/quotes from column name
    let rest = upper.trim_start_matches('`');
    if !rest.starts_with("TABLE_TYPE") {
        return None;
    }
    let rest = rest["TABLE_TYPE".len()..].trim_start().trim_start_matches('`').trim_start();
    let (eq, rest) = if rest.starts_with("!=") {
        (false, rest[2..].trim_start())
    } else if rest.starts_with("<>") {
        (false, rest[2..].trim_start())
    } else if rest.starts_with('=') {
        (true, rest[1..].trim_start())
    } else {
        return None;
    };
    // Extract quoted value
    let value = if rest.starts_with('\'') {
        let end = rest[1..].find('\'')?;
        &body[body.len() - rest.len() + 1..body.len() - rest.len() + 1 + end]
    } else {
        rest.split_whitespace().next()?
    };
    Some((eq, value.to_uppercase()))
}

pub fn parse_show_users_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW", "USERS"]) {
        return None;
    }
    let rest = sql[sql.to_ascii_uppercase().find("USERS").unwrap_or(0) + "USERS".len()..].trim();
    let (_before, like) = split_show_like_clause(rest)?;
    Some(MinimalStatement::ShowUsers { like })
}

pub fn parse_show_status_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW"]) {
        return None;
    }
    let rest = sql["SHOW".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    if !upper.starts_with("STATUS") && !upper.starts_with("SESSION STATUS") && !upper.starts_with("GLOBAL STATUS") {
        return None;
    }
    let rest2 = if upper.starts_with("SESSION STATUS") {
        rest["SESSION STATUS".len()..].trim()
    } else if upper.starts_with("GLOBAL STATUS") {
        rest["GLOBAL STATUS".len()..].trim()
    } else {
        rest["STATUS".len()..].trim()
    };
    let (_before, like) = split_show_like_clause(rest2)?;
    Some(MinimalStatement::ShowStatus { like })
}

pub fn parse_show_variables_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW"]) {
        return None;
    }
    let rest = sql["SHOW".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    if !upper.starts_with("VARIABLES") && !upper.starts_with("SESSION VARIABLES") && !upper.starts_with("GLOBAL VARIABLES") {
        return None;
    }
    let rest2 = if upper.starts_with("SESSION VARIABLES") {
        rest["SESSION VARIABLES".len()..].trim()
    } else if upper.starts_with("GLOBAL VARIABLES") {
        rest["GLOBAL VARIABLES".len()..].trim()
    } else {
        rest["VARIABLES".len()..].trim()
    };
    let (_before, like) = split_show_like_clause(rest2)?;
    Some(MinimalStatement::ShowVariables { like })
}

pub fn parse_show_table_status_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW", "TABLE", "STATUS"]) {
        return None;
    }
    let prefix = "SHOW TABLE STATUS";
    let rest = sql[find_keyword_outside_quotes(&sql.to_ascii_uppercase(), "SHOW TABLE STATUS")?
        + prefix.len()..].trim();
    let (db_part, like) = split_show_like_clause_with_from(rest)?;
    Some(MinimalStatement::ShowTableStatus {
        database: if db_part.is_empty() { None } else { Some(strip_identifier_quotes(db_part).trim().to_string()) },
        like,
    })
}

pub fn parse_show_create_database_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW", "CREATE", "DATABASE"]) {
        return None;
    }
    let upper = sql.to_ascii_uppercase();
    let rest = sql[find_keyword_outside_quotes(&upper, "SHOW CREATE DATABASE")? + "SHOW CREATE DATABASE".len()..].trim();
    // Strip IF NOT EXISTS
    let rest2 = if rest.to_ascii_uppercase().starts_with("IF NOT EXISTS") {
        rest["IF NOT EXISTS".len()..].trim()
    } else {
        rest
    };
    let name = strip_identifier_quotes(rest2.trim());
    Some(MinimalStatement::ShowCreateDatabase { name })
}

pub fn parse_backup_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["BACKUP"]) {
        return None;
    }
    let upper = sql.to_ascii_uppercase();
    let rest = if upper.starts_with("BACKUP TO ") {
        sql["BACKUP TO ".len()..].trim()
    } else if upper.starts_with("BACKUP DATABASE TO ") {
        sql["BACKUP DATABASE TO ".len()..].trim()
    } else {
        return None;
    };
    let path = decode_identifier_or_literal(rest);
    Some(MinimalStatement::BackupTo { path })
}

pub fn parse_restore_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["RESTORE"]) {
        return None;
    }
    let upper = sql.to_ascii_uppercase();
    let rest = if upper.starts_with("RESTORE FROM ") {
        sql["RESTORE FROM ".len()..].trim()
    } else if upper.starts_with("RESTORE DATABASE FROM ") {
        sql["RESTORE DATABASE FROM ".len()..].trim()
    } else {
        return None;
    };
    let path = decode_identifier_or_literal(rest);
    Some(MinimalStatement::RestoreFrom { path })
}

pub fn parse_inspect_backup_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    let rest = if upper.starts_with("INSPECT BACKUP ") {
        sql["INSPECT BACKUP ".len()..].trim()
    } else if upper.starts_with("SHOW BACKUP ") {
        sql["SHOW BACKUP ".len()..].trim()
    } else {
        return None;
    };
    let path = decode_identifier_or_literal(rest);
    Some(MinimalStatement::InspectBackup { path })
}

pub fn parse_show_create_table_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW", "CREATE", "TABLE"]) {
        return None;
    }
    let upper = sql.to_ascii_uppercase();
    let rest = sql[find_keyword_outside_quotes(&upper, "SHOW CREATE TABLE")? + "SHOW CREATE TABLE".len()..].trim();
    let name = parse_object_name(rest)?;
    Some(MinimalStatement::ShowCreateTable { name })
}

pub fn parse_show_indexes_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW"]) {
        return None;
    }
    let rest = sql["SHOW".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    let table_part = if upper.starts_with("INDEXES FROM ") {
        rest["INDEXES FROM ".len()..].trim()
    } else if upper.starts_with("INDEXES IN ") {
        rest["INDEXES IN ".len()..].trim()
    } else if upper.starts_with("INDEX FROM ") {
        rest["INDEX FROM ".len()..].trim()
    } else if upper.starts_with("INDEX IN ") {
        rest["INDEX IN ".len()..].trim()
    } else if upper.starts_with("KEYS FROM ") {
        rest["KEYS FROM ".len()..].trim()
    } else if upper.starts_with("KEYS IN ") {
        rest["KEYS IN ".len()..].trim()
    } else {
        return None;
    };
    let name = parse_object_name(table_part)?;
    Some(MinimalStatement::ShowIndexes { name })
}

pub fn parse_describe_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    let rest = if upper.starts_with("DESCRIBE TABLE ") {
        sql["DESCRIBE TABLE ".len()..].trim()
    } else if upper.starts_with("DESCRIBE ") {
        sql["DESCRIBE ".len()..].trim()
    } else if upper.starts_with("DESC TABLE ") {
        sql["DESC TABLE ".len()..].trim()
    } else if upper.starts_with("DESC ") {
        sql["DESC ".len()..].trim()
    } else {
        return None;
    };
    // If it looks like a table name (not a SELECT etc.) — DESCRIBE can also be EXPLAIN
    // Only match if the rest looks like a table name
    let (table_part, like) = split_show_like_clause(rest)?;
    let name = parse_object_name(table_part.trim())?;
    Some(MinimalStatement::DescribeTable { name, like })
}

pub fn parse_check_table_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["CHECK", "TABLE"]) {
        return None;
    }
    let rest = sql["CHECK TABLE".len()..].trim();
    let name = parse_object_name(rest)?;
    Some(MinimalStatement::CheckTable { name })
}

pub fn parse_analyze_table_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["ANALYZE", "TABLE"]) {
        return None;
    }
    let rest = sql["ANALYZE TABLE".len()..].trim();
    let name = parse_object_name(rest)?;
    Some(MinimalStatement::AnalyzeTable { name })
}

pub fn parse_optimize_table_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["OPTIMIZE", "TABLE"]) {
        return None;
    }
    let rest = sql["OPTIMIZE TABLE".len()..].trim();
    let name = parse_object_name(rest)?;
    Some(MinimalStatement::OptimizeTable { name })
}

pub fn parse_kill_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["KILL"]) {
        return None;
    }
    let rest = sql["KILL".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    let id_str = if upper.starts_with("CONNECTION ") {
        rest["CONNECTION ".len()..].trim()
    } else if upper.starts_with("QUERY ") {
        rest["QUERY ".len()..].trim()
    } else {
        rest
    };
    let connection_id: u64 = id_str.parse().ok()?;
    Some(MinimalStatement::KillConnection { connection_id })
}

pub fn parse_show_grants_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW", "GRANTS"]) {
        return None;
    }
    let rest = sql[sql.to_ascii_uppercase().find("GRANTS").unwrap_or(0) + "GRANTS".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    let username = if upper.starts_with("FOR ") {
        Some(strip_identifier_quotes(rest["FOR ".len()..].trim()))
    } else {
        None
    };
    Some(MinimalStatement::ShowGrants { username })
}

pub fn parse_show_create_user_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW", "CREATE", "USER"]) {
        return None;
    }
    let upper = sql.to_ascii_uppercase();
    let rest = sql[find_keyword_outside_quotes(&upper, "SHOW CREATE USER")? + "SHOW CREATE USER".len()..].trim();
    let username = strip_identifier_quotes(rest);
    Some(MinimalStatement::ShowCreateUser { username })
}

pub fn parse_show_collation_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW", "COLLATION"]) {
        return None;
    }
    let rest = sql[sql.to_ascii_uppercase().find("COLLATION").unwrap_or(0) + "COLLATION".len()..].trim();
    let (_before, like) = split_show_like_clause(rest)?;
    Some(MinimalStatement::ShowCollation { like })
}

pub fn parse_show_character_set_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW"]) {
        return None;
    }
    let rest = sql["SHOW".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    if !upper.starts_with("CHARACTER SET") && !upper.starts_with("CHARSET") {
        return None;
    }
    let rest2 = if upper.starts_with("CHARACTER SET") {
        rest["CHARACTER SET".len()..].trim()
    } else {
        rest["CHARSET".len()..].trim()
    };
    let (_before, like) = split_show_like_clause(rest2)?;
    Some(MinimalStatement::ShowCharacterSet { like })
}

pub fn parse_show_full_tables_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW", "FULL", "TABLES"]) {
        return None;
    }
    let rest = sql[sql.to_ascii_uppercase().find("FULL TABLES").unwrap_or(0) + "FULL TABLES".len()..].trim();
    let (db_part, like, where_table_type) = split_show_clauses(rest)?;
    Some(MinimalStatement::ShowFullTables {
        database: if db_part.is_empty() { None } else { Some(strip_identifier_quotes(db_part).trim().to_string()) },
        like,
        where_table_type,
    })
}

pub fn parse_show_full_columns_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SHOW", "FULL", "COLUMNS"]) {
        return None;
    }
    let rest = sql[sql.to_ascii_uppercase().find("FULL COLUMNS").unwrap_or(0) + "FULL COLUMNS".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    let rest2 = if upper.starts_with("FROM ") || upper.starts_with("IN ") {
        let skip = if upper.starts_with("FROM ") { "FROM ".len() } else { "IN ".len() };
        rest[skip..].trim()
    } else {
        rest
    };
    let (table_part, like) = split_show_like_clause(rest2)?;
    let name = parse_object_name(table_part)?;
    Some(MinimalStatement::ShowFullColumns { name, like })
}
