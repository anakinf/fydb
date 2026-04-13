#[allow(unused_imports)]
use super::ast::*;
#[allow(unused_imports)]
use super::parse_util::*;

pub fn parse_set_session_isolation_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SET"]) {
        return None;
    }
    let rest = sql["SET".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    // SET SESSION TRANSACTION ISOLATION LEVEL ...
    // SET TRANSACTION ISOLATION LEVEL ...
    // SET @@SESSION.TRANSACTION_ISOLATION = ...
    if upper.starts_with("SESSION TRANSACTION ISOLATION LEVEL ") {
        let level_str = rest["SESSION TRANSACTION ISOLATION LEVEL ".len()..].trim();
        let level = parse_isolation_level_spec(level_str)?;
        return Some(MinimalStatement::SetSessionIsolationLevel { level });
    }
    if upper.starts_with("TRANSACTION ISOLATION LEVEL ") {
        let level_str = rest["TRANSACTION ISOLATION LEVEL ".len()..].trim();
        let level = parse_isolation_level_spec(level_str)?;
        return Some(MinimalStatement::SetSessionIsolationLevel { level });
    }
    None
}

pub fn parse_savepoint_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SAVEPOINT"]) {
        return None;
    }
    let rest = sql["SAVEPOINT".len()..].trim();
    let name = strip_identifier_quotes(rest);
    if name.is_empty() {
        return None;
    }
    Some(MinimalStatement::Savepoint { name })
}

pub fn parse_rollback_to_savepoint_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    if upper.starts_with("ROLLBACK TO SAVEPOINT ") {
        let rest = sql["ROLLBACK TO SAVEPOINT ".len()..].trim();
        let name = strip_identifier_quotes(rest);
        return Some(MinimalStatement::RollbackToSavepoint { name });
    }
    if upper.starts_with("ROLLBACK TO ") {
        let rest = sql["ROLLBACK TO ".len()..].trim();
        let name = strip_identifier_quotes(rest);
        return Some(MinimalStatement::RollbackToSavepoint { name });
    }
    None
}

pub fn parse_release_savepoint_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    if upper.starts_with("RELEASE SAVEPOINT ") {
        let rest = sql["RELEASE SAVEPOINT ".len()..].trim();
        let name = strip_identifier_quotes(rest);
        return Some(MinimalStatement::ReleaseSavepoint { name });
    }
    None
}

pub fn parse_grant_statement(sql: &str) -> Option<MinimalStatement> {
    // GRANT privilege ON db.table TO user
    if !starts_with_words(sql, &["GRANT"]) {
        return None;
    }
    let rest = sql["GRANT".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    let on_pos = find_keyword_outside_quotes(&upper, "ON")?;
    let privilege = rest[..on_pos].trim().to_string();
    let after_on = rest[on_pos + "ON".len()..].trim();
    let upper2 = after_on.to_ascii_uppercase();
    let to_pos = find_keyword_outside_quotes(&upper2, "TO")?;
    let scope = after_on[..to_pos].trim();
    let username_raw = after_on[to_pos + "TO".len()..].trim();
    let username = strip_identifier_quotes(username_raw.split('@').next().unwrap_or(username_raw)).trim().to_string();
    let (database, table) = parse_privilege_scope(scope);
    Some(MinimalStatement::Grant { privilege, database, table, username })
}

pub fn parse_revoke_statement(sql: &str) -> Option<MinimalStatement> {
    // REVOKE privilege ON db.table FROM user
    if !starts_with_words(sql, &["REVOKE"]) {
        return None;
    }
    let rest = sql["REVOKE".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    let on_pos = find_keyword_outside_quotes(&upper, "ON")?;
    let privilege = rest[..on_pos].trim().to_string();
    let after_on = rest[on_pos + "ON".len()..].trim();
    let upper2 = after_on.to_ascii_uppercase();
    let from_pos = find_keyword_outside_quotes(&upper2, "FROM")?;
    let scope = after_on[..from_pos].trim();
    let username_raw = after_on[from_pos + "FROM".len()..].trim();
    let username = strip_identifier_quotes(username_raw.split('@').next().unwrap_or(username_raw)).trim().to_string();
    let (database, table) = parse_privilege_scope(scope);
    Some(MinimalStatement::Revoke { privilege, database, table, username })
}

pub fn parse_flush_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["FLUSH"]) {
        return None;
    }
    let rest = sql["FLUSH".len()..].trim().to_ascii_uppercase();
    if rest.starts_with("LOGS") {
        return Some(MinimalStatement::FlushLogs);
    }
    if rest.starts_with("TABLES") {
        return Some(MinimalStatement::FlushTables);
    }
    if rest.starts_with("PRIVILEGES") {
        return Some(MinimalStatement::FlushPrivileges);
    }
    // Default to flush tables for unknown FLUSH
    Some(MinimalStatement::FlushTables)
}

pub fn parse_set_names_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SET"]) {
        return None;
    }
    let rest = sql["SET".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    if upper.starts_with("NAMES ") {
        let charset_raw = rest["NAMES ".len()..].trim();
        // May have COLLATE clause
        let charset = charset_raw.split_whitespace().next().unwrap_or(charset_raw);
        let charset = decode_identifier_or_literal(charset);
        return Some(MinimalStatement::SetNames { charset });
    }
    if upper.starts_with("CHARACTER SET ") {
        let charset_raw = rest["CHARACTER SET ".len()..].trim();
        let charset = charset_raw.split_whitespace().next().unwrap_or(charset_raw);
        let charset = decode_identifier_or_literal(charset);
        return Some(MinimalStatement::SetCharacterSet { charset });
    }
    if upper.starts_with("CHARSET ") {
        let charset_raw = rest["CHARSET ".len()..].trim();
        let charset = charset_raw.split_whitespace().next().unwrap_or(charset_raw);
        let charset = decode_identifier_or_literal(charset);
        return Some(MinimalStatement::SetCharacterSet { charset });
    }
    None
}

pub fn parse_set_variable_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SET"]) {
        return None;
    }
    let rest = sql["SET".len()..].trim();
    let upper = rest.to_ascii_uppercase();

    // Skip things handled elsewhere
    if upper.starts_with("NAMES ") || upper.starts_with("CHARACTER SET ")
        || upper.starts_with("CHARSET ") || upper.starts_with("SESSION TRANSACTION ")
        || upper.starts_with("TRANSACTION ISOLATION ")
    {
        return None;
    }

    // SET autocommit
    if let Some(rest2) = upper.strip_prefix("AUTOCOMMIT") {
        let eq_pos = find_operator_outside_quotes(rest, '=')?;
        let val_str = rest[eq_pos + 1..].trim().to_ascii_uppercase();
        let val = match val_str.as_str() {
            "0" | "FALSE" | "OFF" => false,
            _ => true,
        };
        return Some(MinimalStatement::SetAutocommit { value: val });
    }

    // Determine scope
    let (scope, var_rest) = if upper.starts_with("@@GLOBAL.") {
        (SetScope::Global, rest["@@GLOBAL.".len()..].trim())
    } else if upper.starts_with("@@SESSION.") {
        (SetScope::Session, rest["@@SESSION.".len()..].trim())
    } else if upper.starts_with("@@") {
        (SetScope::Session, rest["@@".len()..].trim())
    } else if upper.starts_with("GLOBAL ") {
        (SetScope::Global, rest["GLOBAL ".len()..].trim())
    } else if upper.starts_with("SESSION ") {
        (SetScope::Session, rest["SESSION ".len()..].trim())
    } else if upper.starts_with("LOCAL ") {
        (SetScope::Session, rest["LOCAL ".len()..].trim())
    } else {
        (SetScope::Session, rest)
    };

    let eq_pos = find_operator_outside_quotes(var_rest, '=')?;
    let name_raw = var_rest[..eq_pos].trim();
    let value_raw = var_rest[eq_pos + 1..].trim();
    let name = strip_identifier_quotes(name_raw).to_lowercase();
    let value = decode_identifier_or_literal(value_raw);

    if name.is_empty() {
        return None;
    }

    // Check for autocommit (case insensitive)
    if name.to_ascii_uppercase() == "AUTOCOMMIT" {
        let val = match value.to_ascii_uppercase().as_str() {
            "0" | "FALSE" | "OFF" => false,
            _ => true,
        };
        return Some(MinimalStatement::SetAutocommit { value: val });
    }

    Some(MinimalStatement::SetVariable { scope, name, value })
}

pub fn parse_select_system_variables(sql: &str) -> Option<MinimalStatement> {
    // SELECT @@var1 [AS alias], @@var2 ... [LIMIT n]
    if !starts_with_words(sql, &["SELECT"]) {
        return None;
    }
    let rest = sql["SELECT".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    // Must start with @@
    if !rest.starts_with("@@") {
        return None;
    }
    // There should be no FROM clause
    if find_keyword_outside_quotes(&upper, "FROM").is_some() {
        return None;
    }

    let (vars_str, _limit) = split_limit_clause(rest)?;
    let items = split_top_level(vars_str, ',');
    let mut vars = Vec::new();

    for item in &items {
        let item = item.trim();
        let (expr_part, alias) = split_select_item_alias(item)?;
        let expr = expr_part.trim();
        if !expr.starts_with("@@") {
            return None; // Mixed @@ and non-@@ not supported
        }
        let var_str = &expr[2..]; // strip @@
        let upper_var = var_str.to_ascii_uppercase();
        let (scope, name) = if upper_var.starts_with("GLOBAL.") {
            (SetScope::Global, strip_identifier_quotes(&var_str["GLOBAL.".len()..]).to_lowercase())
        } else if upper_var.starts_with("SESSION.") {
            (SetScope::Session, strip_identifier_quotes(&var_str["SESSION.".len()..]).to_lowercase())
        } else {
            (SetScope::Session, strip_identifier_quotes(var_str).to_lowercase())
        };
        vars.push(SystemVariableRef {
            scope,
            name,
            alias: alias.map(|a| strip_identifier_quotes(a)),
        });
    }

    if vars.is_empty() {
        return None;
    }
    Some(MinimalStatement::SelectSystemVariables { vars })
}
