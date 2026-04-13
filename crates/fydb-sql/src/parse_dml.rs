#[allow(unused_imports)]
use super::ast::*;
#[allow(unused_imports)]
use super::parse_util::*;

pub fn parse_insert_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    let (replace, ignore, rest) = if upper.starts_with("REPLACE INTO ") {
        (true, false, sql["REPLACE INTO ".len()..].trim())
    } else if upper.starts_with("REPLACE ") {
        (true, false, sql["REPLACE ".len()..].trim())
    } else if upper.starts_with("INSERT IGNORE INTO ") {
        (false, true, sql["INSERT IGNORE INTO ".len()..].trim())
    } else if upper.starts_with("INSERT IGNORE ") {
        (false, true, sql["INSERT IGNORE ".len()..].trim())
    } else if upper.starts_with("INSERT INTO ") {
        (false, false, sql["INSERT INTO ".len()..].trim())
    } else if upper.starts_with("INSERT ") {
        (false, false, sql["INSERT ".len()..].trim())
    } else {
        return None;
    };

    // Parse: table_name [(col1, col2, ...)] VALUES (v1, v2), ... [ON DUPLICATE KEY UPDATE ...]
    // Find VALUES first to correctly identify the table name.
    let rest_upper = rest.to_ascii_uppercase();

    let (name, columns, values_str) = if let Some(values_pos) = find_keyword_outside_quotes(&rest_upper, "VALUES") {
        let before_values = rest[..values_pos].trim();
        // Check if there's a column list just before VALUES: `table_name (col1, col2)`
        let (table_str, cols) = if before_values.ends_with(')') {
            if let Some(open) = before_values.rfind('(') {
                let table_part = before_values[..open].trim();
                let cols = parse_parenthesized_column_list(&before_values[open..]);
                (table_part, cols)
            } else {
                (before_values, None)
            }
        } else {
            (before_values, None)
        };
        let name = parse_object_name(table_str)?;
        let vals_body = rest[values_pos + "VALUES".len()..].trim_start();
        (name, cols, vals_body)
    } else if let Some(set_pos) = find_keyword_outside_quotes(&rest_upper, "SET") {
        // INSERT ... SET col=val, ...
        let table_str = rest[..set_pos].trim();
        let name = parse_object_name(table_str)?;
        let set_body = rest[set_pos + "SET".len()..].trim();
        let assignments: Vec<Assignment> = split_top_level(set_body, ',')
            .into_iter()
            .filter_map(|a| parse_assignment(&a))
            .collect();
        let cols: Vec<String> = assignments.iter().map(|a| a.column.clone()).collect();
        let vals: Vec<String> = assignments.iter().map(|a| a.value.clone()).collect();
        return Some(MinimalStatement::InsertInto {
            name,
            replace,
            ignore,
            columns: Some(cols),
            rows: vec![vals],
            on_duplicate_assignments: vec![],
        });
    } else {
        return None;
    };

    // Parse row tuples
    let on_dup_pos = find_keyword_outside_quotes(&values_str.to_ascii_uppercase(), "ON DUPLICATE KEY UPDATE");
    let (rows_str, on_dup_str) = if let Some(pos) = on_dup_pos {
        (&values_str[..pos], &values_str[pos + "ON DUPLICATE KEY UPDATE".len()..])
    } else {
        (values_str, "")
    };

    let mut rows = Vec::new();
    let tuple_strs = split_top_level(rows_str, ',');
    let mut current_tuple: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut buf = String::new();
    // Actually, split by '),' pattern at top level
    let row_tuples = extract_row_tuples(rows_str);
    for tuple in &row_tuples {
        let inner = tuple.trim().trim_start_matches('(').trim_end_matches(')');
        let vals: Vec<String> = split_top_level(inner, ',')
            .into_iter()
            .map(|v| decode_identifier_or_literal(v.trim()))
            .collect();
        rows.push(vals);
    }

    let on_duplicate_assignments: Vec<Assignment> = if !on_dup_str.is_empty() {
        split_top_level(on_dup_str.trim(), ',')
            .into_iter()
            .filter_map(|a| parse_assignment(&a))
            .collect()
    } else {
        vec![]
    };

    Some(MinimalStatement::InsertInto {
        name,
        replace,
        ignore,
        columns,
        rows,
        on_duplicate_assignments,
    })
}

/// Extract row tuples `(v1, v2), (v3, v4)` as individual strings.
fn extract_row_tuples(input: &str) -> Vec<String> {
    let mut tuples = Vec::new();
    let mut depth: i32 = 0;
    let mut start = 0;
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        let ch = bytes[i] as char;
        if ch == '\'' || ch == '"' || ch == '`' {
            let quote = ch;
            i += 1;
            while i < n {
                let c2 = bytes[i] as char;
                if c2 == '\\' { i += 2; continue; }
                if c2 == quote { i += 1; break; }
                i += 1;
            }
            continue;
        }
        if ch == '(' {
            if depth == 0 {
                start = i;
            }
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
            if depth == 0 {
                tuples.push(input[start..=i].to_string());
            }
        }
        i += 1;
    }
    tuples
}

/// Parse a from-less SELECT: `SELECT expr1 [AS alias1], expr2 [AS alias2], ...`
/// This handles SELECT with function calls, literals, and expressions but no FROM clause.
pub fn parse_select_expr_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SELECT"]) {
        return None;
    }
    let rest = sql["SELECT".len()..].trim_start();
    let upper_rest = rest.to_ascii_uppercase();

    // Must NOT contain FROM at top level (otherwise it's a SelectAllFrom)
    if find_keyword_outside_quotes(&upper_rest, "FROM").is_some() {
        return None;
    }

    let items = split_top_level(rest, ',');
    let mut expressions = Vec::new();
    for item in &items {
        let item = item.trim();
        if item.is_empty() { continue; }
        let (expr_part, alias) = split_select_item_alias(item)?;
        let alias = alias.map(ToString::to_string);
        // Try as a function call / expression
        if let Some(expr) = parse_select_expr(expr_part) {
            expressions.push((expr, alias));
        } else {
            // Try as a literal (number or string)
            let trimmed = expr_part.trim();
            let upper_trimmed = trimmed.to_ascii_uppercase();
            if upper_trimmed == "NULL" {
                expressions.push((Expr::Null, alias));
            } else if trimmed.starts_with('\'') && trimmed.ends_with('\'') {
                let inner = &trimmed[1..trimmed.len()-1];
                expressions.push((Expr::Literal(inner.to_string()), alias));
            } else if trimmed.parse::<f64>().is_ok() {
                expressions.push((Expr::Literal(trimmed.to_string()), alias));
            } else {
                return None; // Can't parse this as a from-less expression
            }
        }
    }
    if expressions.is_empty() {
        return None;
    }
    Some(MinimalStatement::SelectExpr { expressions })
}

pub fn parse_select_all_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["SELECT"]) {
        return None;
    }
    let rest = sql["SELECT".len()..].trim_start();

    // Check for DISTINCT
    let upper_rest = rest.to_ascii_uppercase();
    let (distinct, rest) = if upper_rest.starts_with("DISTINCT ") {
        (true, rest["DISTINCT ".len()..].trim_start())
    } else {
        (false, rest)
    };

    // Find FROM keyword
    let upper = rest.to_ascii_uppercase();
    let from_pos = find_keyword_outside_quotes(&upper, "FROM")?;

    let columns_str = rest[..from_pos].trim();
    let after_from = rest[from_pos + "FROM".len()..].trim();

    // Extract clauses: WHERE, GROUP BY, HAVING, ORDER BY, LIMIT
    let (after_from, limit) = split_limit_clause(after_from)?;
    let (after_from, order_by) = split_order_by_clause(after_from)?;
    let (after_from, having) = split_having_clause(after_from)?;
    let (after_from, group_by) = split_group_by_clause(after_from)?;
    let (source_str, predicates, subquery_predicates, or_groups) = split_where_predicates_clause(after_from)?;

    let (name, base_alias, joins) = parse_select_source_multi(source_str)?;
    let (selected_columns, aggregates) = parse_select_columns(columns_str)?;

    Some(MinimalStatement::SelectAllFrom {
        distinct,
        selected_columns,
        aggregates,
        name,
        base_alias,
        joins,
        predicates,
        subquery_predicates,
        or_groups,
        group_by,
        having,
        order_by,
        limit,
    })
}

pub fn parse_update_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["UPDATE"]) {
        return None;
    }
    let rest = sql["UPDATE".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    let set_pos = find_keyword_outside_quotes(&upper, "SET")?;
    let table_str = rest[..set_pos].trim();
    let name = parse_object_name(table_str)?;
    let after_set = rest[set_pos + "SET".len()..].trim();

    let (before_limit, limit) = split_limit_clause(after_set)?;
    let (before_order, order_by) = split_order_by_clause(before_limit)?;
    let (assignments_str, predicates, _, _or_groups) = split_where_predicates_clause(before_order)?;

    let assignments: Vec<Assignment> = split_top_level(assignments_str, ',')
        .into_iter()
        .filter_map(|a| parse_assignment(&a))
        .collect();

    Some(MinimalStatement::Update { name, assignments, predicates, order_by, limit })
}

pub fn parse_delete_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["DELETE"]) {
        return None;
    }
    let upper = sql.to_ascii_uppercase();
    let rest = if upper.starts_with("DELETE FROM ") {
        sql["DELETE FROM ".len()..].trim()
    } else if upper.starts_with("DELETE ") {
        // DELETE table WHERE ... or DELETE FROM table WHERE ...
        let after = sql["DELETE ".len()..].trim();
        let upper2 = after.to_ascii_uppercase();
        if upper2.starts_with("FROM ") {
            &after["FROM ".len()..]
        } else {
            after
        }
    } else {
        return None;
    };

    let (before_limit, limit) = split_limit_clause(rest)?;
    let (before_order, order_by) = split_order_by_clause(before_limit)?;
    let (table_str, predicates, subquery_predicates, _or_groups) = split_where_predicates_clause(before_order)?;
    let name = parse_object_name(table_str)?;

    Some(MinimalStatement::DeleteFrom { name, predicates, subquery_predicates, order_by, limit })
}
