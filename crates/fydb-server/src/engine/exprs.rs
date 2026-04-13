#[allow(unused_imports)]
use std::{
    cmp::Ordering as CmpOrdering,
    collections::{BTreeMap, BTreeSet},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use serde_json::Value as JsonValue;
#[allow(unused_imports)]
use fydb_protocol::{ColumnDefinition, TextResultset, column_flags};
#[allow(unused_imports)]
use fydb_session::SessionState;
#[allow(unused_imports)]
use fydb_sql::{
    BinaryOperator, BoolOperator, Expr, MinimalStatement, ObjectName, OrderBy,
    Predicate, PredicateOperator as SqlPredicateOperator,
    SelectAggregate, SelectJoin, SelectJoinType, SelectProjection,
};
#[allow(unused_imports)]
use fydb_storage::{
    ColumnCatalog, IndexCatalog, Privilege, Row, RowPredicate, TableCatalog,
    PredicateOperator as StoragePredicateOperator,
};
#[allow(unused_imports)]
use crate::protocol_error::ProtocolError;
use super::{
    ServerState, ExecutionOutcome, execute_query,
    SQLSTATE_GENERAL_ERROR, SQLSTATE_UNKNOWN_COLUMN,
    SQLSTATE_NOT_SUPPORTED,
};
use super::helpers::{map_catalog_error, check_privilege, resolve_object_name};
use super::query::{
    project_table_resultset, project_optional_text_resultset, apply_limit, sort_optional_text_rows,
};
use super::runtime_views::{filter_optional_text_rows_by_predicates, text_like_matches};


// ---------------------------------------------------------------------------
// P0 helper: reconstruct SELECT SQL from a MinimalStatement for UNION
// ---------------------------------------------------------------------------
pub(crate) fn reconstruct_select(stmt: &MinimalStatement) -> String {
    match stmt {
        MinimalStatement::SelectAllFrom {
            distinct,
            selected_columns,
            aggregates,
            name,
            base_alias: _,
            joins,
            predicates,
            subquery_predicates: _,
            or_groups: _,
            group_by,
            having,
            order_by,
            limit,
        } => {
            let mut sql = String::from("SELECT ");
            if *distinct { sql.push_str("DISTINCT "); }
            let mut items: Vec<String> = Vec::new();
            for col in selected_columns {
                let mut s = col.name.clone();
                if let Some(alias) = &col.alias {
                    s.push_str(" AS ");
                    s.push_str(alias);
                }
                items.push(s);
            }
            for agg in aggregates {
                let expr = match &agg.aggregate {
                    SelectAggregate::CountAll => "COUNT(*)".to_string(),
                    SelectAggregate::CountColumn(c) => format!("COUNT({})", c),
                    SelectAggregate::Min(c) => format!("MIN({})", c),
                    SelectAggregate::Max(c) => format!("MAX({})", c),
                    SelectAggregate::Sum(c) => format!("SUM({})", c),
                    SelectAggregate::Avg(c) => format!("AVG({})", c),
                };
                if let Some(alias) = &agg.alias {
                    items.push(format!("{} AS {}", expr, alias));
                } else {
                    items.push(expr);
                }
            }
            if items.is_empty() {
                sql.push('*');
            } else {
                sql.push_str(&items.join(", "));
            }
            sql.push_str(" FROM ");
            if let Some(schema) = &name.schema {
                sql.push_str(schema);
                sql.push('.');
            }
            sql.push_str(&name.name);
            for join in joins {
                sql.push_str(if join.join_type == SelectJoinType::Left { " LEFT JOIN " } else { " JOIN " });
                if let Some(schema) = &join.name.schema {
                    sql.push_str(schema);
                    sql.push('.');
                }
                sql.push_str(&join.name.name);
                sql.push_str(" ON ");
                sql.push_str(&join.left_column);
                sql.push_str(" = ");
                sql.push_str(&join.right_column);
            }
            if !predicates.is_empty() {
                sql.push_str(" WHERE ");
                let conds: Vec<String> = predicates.iter().map(|p| {
                    if p.operator == SqlPredicateOperator::IsNull {
                        format!("{} IS NULL", p.column)
                    } else if p.operator == SqlPredicateOperator::IsNotNull {
                        format!("{} IS NOT NULL", p.column)
                    } else {
                        format!("{} {} '{}'", p.column, p.operator.as_sql(), p.value)
                    }
                }).collect();
                sql.push_str(&conds.join(" AND "));
            }
            if !group_by.is_empty() {
                sql.push_str(" GROUP BY ");
                sql.push_str(&group_by.join(", "));
            }
            if !having.is_empty() {
                sql.push_str(" HAVING ");
                let conds: Vec<String> = having.iter().map(|p| {
                    format!("{} {} '{}'", p.column, p.operator.as_sql(), p.value)
                }).collect();
                sql.push_str(&conds.join(" AND "));
            }
            if !order_by.is_empty() {
                sql.push_str(" ORDER BY ");
                let ords: Vec<String> = order_by.iter().map(|o| {
                    if o.descending { format!("{} DESC", o.column) } else { o.column.clone() }
                }).collect();
                sql.push_str(&ords.join(", "));
            }
            if let Some(limit) = limit {
                sql.push_str(&format!(" LIMIT {}", limit));
            }
            sql
        }
        MinimalStatement::Union { left, right, all } => {
            let l = reconstruct_select(left);
            let r = reconstruct_select(right);
            if *all { format!("{} UNION ALL {}", l, r) } else { format!("{} UNION {}", l, r) }
        }
        _ => String::new(),
    }
}

// ---------------------------------------------------------------------------
// P0 helper: DISTINCT dedup
// ---------------------------------------------------------------------------
pub(crate) fn dedup_resultset(resultset: &mut TextResultset) {
    let mut seen = BTreeSet::new();
    resultset.rows.retain(|row| {
        let key: Vec<String> = row.iter().map(|v| v.clone().unwrap_or_default()).collect();
        seen.insert(key)
    });
}

// ---------------------------------------------------------------------------
// P0 helper: check if any SELECT projection has an expression
// ---------------------------------------------------------------------------
pub(crate) fn has_expr_projections(columns: &[SelectProjection]) -> bool {
    columns.iter().any(|c| c.expr.is_some())
}

pub(crate) fn format_expr_label(expr: &Expr) -> String {
    match expr {
        Expr::Column(name) => name.clone(),
        Expr::Literal(value) => value.clone(),
        Expr::Null => "NULL".to_string(),
        Expr::Case {
            when_clauses,
            else_clause,
        } => {
            let mut parts = Vec::new();
            parts.push("CASE".to_string());
            for (condition, value) in when_clauses {
                parts.push(format!(
                    "WHEN {} THEN {}",
                    format_expr_label(condition),
                    format_expr_label(value)
                ));
            }
            if let Some(else_expr) = else_clause {
                parts.push(format!("ELSE {}", format_expr_label(else_expr)));
            }
            parts.push("END".to_string());
            parts.join(" ")
        }
        Expr::BinaryOp { left, op, right } => {
            format!(
                "{} {} {}",
                format_expr_label(left),
                match op {
                    BinaryOperator::Add => "+",
                    BinaryOperator::Sub => "-",
                    BinaryOperator::Mul => "*",
                    BinaryOperator::Div => "/",
                    BinaryOperator::Mod => "%",
                },
                format_expr_label(right)
            )
        }
        Expr::Compare { left, op, right } => {
            format!(
                "{} {} {}",
                format_expr_label(left),
                match op {
                    SqlPredicateOperator::Eq => "=",
                    SqlPredicateOperator::NotEq => "<>",
                    SqlPredicateOperator::Lt => "<",
                    SqlPredicateOperator::Lte => "<=",
                    SqlPredicateOperator::Gt => ">",
                    SqlPredicateOperator::Gte => ">=",
                    SqlPredicateOperator::Like => "LIKE",
                    SqlPredicateOperator::NotLike => "NOT LIKE",
                    SqlPredicateOperator::IsNull => "IS NULL",
                    SqlPredicateOperator::IsNotNull => "IS NOT NULL",
                },
                format_expr_label(right)
            )
        }
        Expr::BoolOp { left, op, right } => {
            format!(
                "{} {} {}",
                format_expr_label(left),
                match op {
                    BoolOperator::And => "AND",
                    BoolOperator::Or => "OR",
                },
                format_expr_label(right)
            )
        }
        Expr::IsNull { expr, negated } => {
            if *negated {
                format!("{} IS NOT NULL", format_expr_label(expr))
            } else {
                format!("{} IS NULL", format_expr_label(expr))
            }
        }
        Expr::Function { name, args } => {
            let arg_labels = args
                .iter()
                .map(format_expr_label)
                .collect::<Vec<_>>()
                .join(", ");
            format!("{}({})", name.to_ascii_uppercase(), arg_labels)
        }
        Expr::Negate(inner) => format!("-{}", format_expr_label(inner)),
    }
}

// ---------------------------------------------------------------------------
// P0 helper: project with expression evaluation
// ---------------------------------------------------------------------------
pub(crate) fn project_with_expressions(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    rows: &[Row],
    selected_columns: &[SelectProjection],
) -> Result<TextResultset, ProtocolError> {
    if selected_columns.is_empty() {
        return project_table_resultset(schema, table_name, columns, rows, selected_columns);
    }
    let result_columns: Vec<ColumnDefinition> = selected_columns.iter().map(|sc| {
        let label = sc.alias.as_ref().unwrap_or(&sc.name).clone();
        ColumnDefinition::string(schema, table_name, &label)
    }).collect();
    let result_rows: Vec<Vec<Option<String>>> = rows.iter().map(|row| {
        selected_columns.iter().map(|sc| {
            if let Some(expr) = &sc.expr {
                evaluate_expr(expr, columns, row)
            } else {
                // Plain column reference
                let col_name = &sc.name;
                resolve_column_value(columns, row, col_name)
            }
        }).collect()
    }).collect();
    Ok(TextResultset { columns: result_columns, rows: result_rows })
}

pub(crate) fn resolve_column_value(columns: &[ColumnCatalog], row: &Row, col_name: &str) -> Option<String> {
    // Helper: map NULL sentinel to None for nullable columns
    let map_val = |idx: usize, val: &String| -> Option<String> {
        if val == fydb_storage::NULL_SENTINEL && columns.get(idx).map_or(false, |c| c.nullable) {
            None
        } else {
            Some(val.clone())
        }
    };
    // Try exact match first
    if let Some(idx) = columns.iter().position(|c| c.name.eq_ignore_ascii_case(col_name)) {
        return row.values.get(idx).and_then(|v| map_val(idx, v));
    }
    // Try table.column match: strip table prefix
    if let Some((_table, col)) = col_name.rsplit_once('.') {
        if let Some(idx) = columns.iter().position(|c| c.name.eq_ignore_ascii_case(col)) {
            return row.values.get(idx).and_then(|v| map_val(idx, v));
        }
    }
    // Try matching suffix of qualified column names
    if let Some(idx) = columns.iter().position(|c| {
        c.name.rsplit_once('.').is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(col_name))
    }) {
        return row.values.get(idx).and_then(|v| map_val(idx, v));
    }
    None
}

// ---------------------------------------------------------------------------
// P0 helper: evaluate an AST expression against a row
// ---------------------------------------------------------------------------
pub(crate) fn evaluate_expr(expr: &Expr, columns: &[ColumnCatalog], row: &Row) -> Option<String> {
    match expr {
        Expr::Column(name) => resolve_column_value(columns, row, name),
        Expr::Literal(lit) => Some(lit.clone()),
        Expr::Null => None,
        Expr::Negate(inner) => {
            let val = evaluate_expr(inner, columns, row)?;
            if let Ok(n) = val.parse::<f64>() {
                Some(format_number(-n))
            } else {
                Some(format!("-{}", val))
            }
        }
        Expr::BinaryOp { left, op, right } => {
            let l = evaluate_expr(left, columns, row)?;
            let r = evaluate_expr(right, columns, row)?;
            let ln: f64 = l.parse().ok()?;
            let rn: f64 = r.parse().ok()?;
            let result = match op {
                BinaryOperator::Add => ln + rn,
                BinaryOperator::Sub => ln - rn,
                BinaryOperator::Mul => ln * rn,
                BinaryOperator::Div => if rn == 0.0 { return None; } else { ln / rn },
                BinaryOperator::Mod => if rn == 0.0 { return None; } else { ln % rn },
            };
            Some(format_number(result))
        }
        Expr::Compare { left, op, right } => {
            let l = evaluate_expr(left, columns, row);
            let r = evaluate_expr(right, columns, row);
            let result = match op {
                SqlPredicateOperator::IsNull => l.is_none(),
                SqlPredicateOperator::IsNotNull => l.is_some(),
                _ => {
                    let l = l?;
                    let r = r?;
                    match op {
                        SqlPredicateOperator::Eq => l.eq_ignore_ascii_case(&r),
                        SqlPredicateOperator::NotEq => !l.eq_ignore_ascii_case(&r),
                        SqlPredicateOperator::Lt => compare_values(&l, &r) == CmpOrdering::Less,
                        SqlPredicateOperator::Lte => compare_values(&l, &r) != CmpOrdering::Greater,
                        SqlPredicateOperator::Gt => compare_values(&l, &r) == CmpOrdering::Greater,
                        SqlPredicateOperator::Gte => compare_values(&l, &r) != CmpOrdering::Less,
                        SqlPredicateOperator::Like => text_like_matches(&l, &r),
                        SqlPredicateOperator::NotLike => !text_like_matches(&l, &r),
                        _ => false,
                    }
                }
            };
            Some(if result { "1" } else { "0" }.to_string())
        }
        Expr::BoolOp { left, op, right } => {
            let l = evaluate_expr(left, columns, row).map(|v| v != "0" && v != fydb_storage::NULL_SENTINEL).unwrap_or(false);
            let r = evaluate_expr(right, columns, row).map(|v| v != "0" && v != fydb_storage::NULL_SENTINEL).unwrap_or(false);
            let result = match op {
                BoolOperator::And => l && r,
                BoolOperator::Or => l || r,
            };
            Some(if result { "1" } else { "0" }.to_string())
        }
        Expr::IsNull { expr: inner, negated } => {
            let val = evaluate_expr(inner, columns, row);
            let is_null = val.is_none();
            let result = if *negated { !is_null } else { is_null };
            Some(if result { "1" } else { "0" }.to_string())
        }
        Expr::Case { when_clauses, else_clause } => {
            for (cond, then_expr) in when_clauses {
                let cond_val = evaluate_expr(cond, columns, row);
                if cond_val.as_deref() == Some("1") {
                    return evaluate_expr(then_expr, columns, row);
                }
            }
            if let Some(else_expr) = else_clause {
                evaluate_expr(else_expr, columns, row)
            } else {
                None
            }
        }
        Expr::Function { name, args } => {
            evaluate_builtin_function(name, args, columns, row)
        }
    }
}

pub(crate) fn compare_values(a: &str, b: &str) -> CmpOrdering {
    if let (Ok(an), Ok(bn)) = (a.parse::<f64>(), b.parse::<f64>()) {
        an.partial_cmp(&bn).unwrap_or(CmpOrdering::Equal)
    } else {
        a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase())
    }
}

pub(crate) fn format_number(n: f64) -> String {
    if n == n.floor() && n.abs() < i64::MAX as f64 {
        format!("{}", n as i64)
    } else {
        format!("{}", n)
    }
}

// ---------------------------------------------------------------------------
// P0 helper: built-in function evaluator (20+ functions)
// ---------------------------------------------------------------------------
pub(crate) fn evaluate_builtin_function(
    name: &str,
    args: &[Expr],
    columns: &[ColumnCatalog],
    row: &Row,
) -> Option<String> {
    let eval = |idx: usize| -> Option<String> {
        args.get(idx).and_then(|e| evaluate_expr(e, columns, row))
    };
    let eval_or_empty = |idx: usize| -> String {
        eval(idx).unwrap_or_default()
    };

    match name.to_ascii_uppercase().as_str() {
        // -- String functions --
        "UPPER" | "UCASE" => Some(eval_or_empty(0).to_ascii_uppercase()),
        "LOWER" | "LCASE" => Some(eval_or_empty(0).to_ascii_lowercase()),
        "LENGTH" | "CHAR_LENGTH" | "CHARACTER_LENGTH" => Some(eval_or_empty(0).len().to_string()),
        "CONCAT" => {
            let mut result = String::new();
            for (i, _) in args.iter().enumerate() {
                match eval(i) {
                    Some(v) => result.push_str(&v),
                    None => return None, // MySQL CONCAT returns NULL if any arg is NULL
                }
            }
            Some(result)
        }
        "CONCAT_WS" => {
            let sep = eval_or_empty(0);
            let parts: Vec<String> = (1..args.len()).filter_map(|i| eval(i)).collect();
            Some(parts.join(&sep))
        }
        "SUBSTRING" | "SUBSTR" | "MID" => {
            let s = eval_or_empty(0);
            let start = eval(1).and_then(|v| v.parse::<i64>().ok()).unwrap_or(1);
            let start = if start < 1 { 0usize } else { (start - 1) as usize };
            let len = eval(2).and_then(|v| v.parse::<usize>().ok());
            let chars: Vec<char> = s.chars().collect();
            let end = match len {
                Some(l) => (start + l).min(chars.len()),
                None => chars.len(),
            };
            Some(chars.get(start..end).map(|c| c.iter().collect()).unwrap_or_default())
        }
        "LEFT" => {
            let s = eval_or_empty(0);
            let n = eval(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            Some(s.chars().take(n).collect())
        }
        "RIGHT" => {
            let s = eval_or_empty(0);
            let n = eval(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            let chars: Vec<char> = s.chars().collect();
            let start = chars.len().saturating_sub(n);
            Some(chars[start..].iter().collect())
        }
        "TRIM" => Some(eval_or_empty(0).trim().to_string()),
        "LTRIM" => Some(eval_or_empty(0).trim_start().to_string()),
        "RTRIM" => Some(eval_or_empty(0).trim_end().to_string()),
        "LPAD" => {
            let s = eval_or_empty(0);
            let len = eval(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            let pad = eval_or_empty(2);
            if s.len() >= len { Some(s.chars().take(len).collect()) }
            else {
                let need = len - s.len();
                let pad_chars: Vec<char> = pad.chars().collect();
                if pad_chars.is_empty() { return Some(s); }
                let prefix: String = pad_chars.iter().cycle().take(need).collect();
                Some(format!("{}{}", prefix, s))
            }
        }
        "RPAD" => {
            let s = eval_or_empty(0);
            let len = eval(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            let pad = eval_or_empty(2);
            if s.len() >= len { Some(s.chars().take(len).collect()) }
            else {
                let need = len - s.len();
                let pad_chars: Vec<char> = pad.chars().collect();
                if pad_chars.is_empty() { return Some(s); }
                let suffix: String = pad_chars.iter().cycle().take(need).collect();
                Some(format!("{}{}", s, suffix))
            }
        }
        "REPLACE" => {
            let s = eval_or_empty(0);
            let from = eval_or_empty(1);
            let to = eval_or_empty(2);
            Some(s.replace(&from, &to))
        }
        "REVERSE" => Some(eval_or_empty(0).chars().rev().collect()),
        "REPEAT" => {
            let s = eval_or_empty(0);
            let n = eval(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            Some(s.repeat(n))
        }
        "LOCATE" | "INSTR" => {
            let (haystack, needle) = if name.eq_ignore_ascii_case("INSTR") {
                (eval_or_empty(0), eval_or_empty(1))
            } else {
                (eval_or_empty(1), eval_or_empty(0))
            };
            match haystack.to_ascii_lowercase().find(&needle.to_ascii_lowercase()) {
                Some(pos) => Some((pos + 1).to_string()),
                None => Some("0".to_string()),
            }
        }
        // -- Numeric functions --
        "ABS" => {
            let n: f64 = eval(0)?.parse().ok()?;
            Some(format_number(n.abs()))
        }
        "ROUND" => {
            let n: f64 = eval(0)?.parse().ok()?;
            let decimals = eval(1).and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
            let factor = 10f64.powi(decimals);
            Some(format_number((n * factor).round() / factor))
        }
        "FLOOR" => {
            let n: f64 = eval(0)?.parse().ok()?;
            Some(format_number(n.floor()))
        }
        "CEIL" | "CEILING" => {
            let n: f64 = eval(0)?.parse().ok()?;
            Some(format_number(n.ceil()))
        }
        "MOD" => {
            let a: f64 = eval(0)?.parse().ok()?;
            let b: f64 = eval(1)?.parse().ok()?;
            if b == 0.0 { return None; }
            Some(format_number(a % b))
        }
        "POWER" | "POW" => {
            let a: f64 = eval(0)?.parse().ok()?;
            let b: f64 = eval(1)?.parse().ok()?;
            Some(format_number(a.powf(b)))
        }
        "SQRT" => {
            let n: f64 = eval(0)?.parse().ok()?;
            if n < 0.0 { return None; }
            Some(format!("{}", n.sqrt()))
        }
        "SIGN" => {
            let n: f64 = eval(0)?.parse().ok()?;
            Some(if n > 0.0 { "1" } else if n < 0.0 { "-1" } else { "0" }.to_string())
        }
        "TRUNCATE" => {
            let n: f64 = eval(0)?.parse().ok()?;
            let d = eval(1).and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
            let factor = 10f64.powi(d);
            Some(format_number((n * factor).trunc() / factor))
        }
        "GREATEST" => {
            let vals: Vec<f64> = (0..args.len()).filter_map(|i| eval(i).and_then(|v| v.parse().ok())).collect();
            vals.iter().cloned().reduce(f64::max).map(format_number)
        }
        "LEAST" => {
            let vals: Vec<f64> = (0..args.len()).filter_map(|i| eval(i).and_then(|v| v.parse().ok())).collect();
            vals.iter().cloned().reduce(f64::min).map(format_number)
        }
        // -- Date/Time functions --
        "NOW" | "CURRENT_TIMESTAMP" | "SYSDATE" => {
            let now = chrono_now();
            Some(now)
        }
        "CURDATE" | "CURRENT_DATE" => {
            let now = chrono_now();
            Some(now.split(' ').next().unwrap_or(&now).to_string())
        }
        "CURTIME" | "CURRENT_TIME" => {
            let now = chrono_now();
            Some(now.split(' ').nth(1).unwrap_or("00:00:00").to_string())
        }
        "YEAR" => extract_date_part(eval(0)?, 0),
        "MONTH" => extract_date_part(eval(0)?, 1),
        "DAY" | "DAYOFMONTH" => extract_date_part(eval(0)?, 2),
        "HOUR" => extract_time_part(eval(0)?, 0),
        "MINUTE" => extract_time_part(eval(0)?, 1),
        "SECOND" => extract_time_part(eval(0)?, 2),
        "DATE" => {
            let s = eval(0)?;
            Some(s.split(' ').next().unwrap_or(&s).to_string())
        }
        "DATEDIFF" => {
            let a = eval(0)?;
            let b = eval(1)?;
            let da = parse_date_days(&a)?;
            let db = parse_date_days(&b)?;
            Some((da - db).to_string())
        }
        "INTERVAL" => {
            // Return "value unit" string for DATE_ADD/DATE_SUB to consume
            let val = eval(0)?;
            let unit = eval(1)?;
            Some(format!("{} {}", val, unit))
        }
        "DATE_ADD" | "ADDDATE" => {
            let d = eval(0)?;
            let interval_str = eval(1).unwrap_or_default();
            if let Some((val, unit)) = parse_interval_str(&interval_str) {
                date_add_interval(&d, val, &unit)
            } else {
                let days = interval_str.parse::<i64>().unwrap_or(0);
                date_add_days(&d, days)
            }
        }
        "DATE_SUB" | "SUBDATE" => {
            let d = eval(0)?;
            let interval_str = eval(1).unwrap_or_default();
            if let Some((val, unit)) = parse_interval_str(&interval_str) {
                date_add_interval(&d, -val, &unit)
            } else {
                let days = interval_str.parse::<i64>().unwrap_or(0);
                date_add_days(&d, -days)
            }
        }
        // -- Control flow --
        "IF" => {
            let cond = eval(0).map(|v| v != "0" && v != fydb_storage::NULL_SENTINEL).unwrap_or(false);
            if cond { eval(1) } else { eval(2) }
        }
        "IFNULL" => {
            match eval(0) {
                Some(v) => Some(v),
                None => eval(1),
            }
        }
        "NULLIF" => {
            let a = eval(0);
            let b = eval(1);
            if a == b { None } else { a }
        }
        "COALESCE" => {
            for i in 0..args.len() {
                if let Some(v) = eval(i) {
                    return Some(v);
                }
            }
            None
        }
        "CAST" | "CONVERT" => {
            // Simplified: just pass through the value
            eval(0)
        }
        "JSON_EXTRACT" => {
            let json_text = eval(0)?;
            let path = eval(1)?;
            json_extract_path(&json_text, &path)
        }
        "LAST_INSERT_ID" => {
            // Return 0 (or the session's last insert id if tracked)
            Some("0".to_string())
        }
        "VERSION" => Some("5.7.99-FYDB".to_string()),
        "DATABASE" | "SCHEMA" => {
            // We don't have session access here, return NULL
            Some(fydb_storage::NULL_SENTINEL.to_string())
        }
        "USER" | "CURRENT_USER" => Some("root@localhost".to_string()),
        "CONNECTION_ID" => Some("0".to_string()),
        // -- Spatial / GIS functions --
        "ST_GEOMFROMTEXT" => {
            let wkt = eval(0)?;
            // Validate that it parses; store as WKT string
            fydb_storage::spatial::st_geom_from_text(&wkt).ok()?;
            Some(wkt)
        }
        "ST_ASTEXT" => {
            let wkt = eval(0)?;
            let geom = fydb_storage::spatial::st_geom_from_text(&wkt).ok()?;
            Some(fydb_storage::spatial::st_as_text(&geom))
        }
        "ST_DISTANCE" => {
            let wkt_a = eval(0)?;
            let wkt_b = eval(1)?;
            let a = fydb_storage::spatial::st_geom_from_text(&wkt_a).ok()?;
            let b = fydb_storage::spatial::st_geom_from_text(&wkt_b).ok()?;
            Some(format!("{}", fydb_storage::spatial::st_distance(&a, &b)))
        }
        "ST_WITHIN" => {
            let wkt_a = eval(0)?;
            let wkt_b = eval(1)?;
            let a = fydb_storage::spatial::st_geom_from_text(&wkt_a).ok()?;
            let b = fydb_storage::spatial::st_geom_from_text(&wkt_b).ok()?;
            Some(if fydb_storage::spatial::st_within(&a, &b) { "1" } else { "0" }.to_string())
        }
        "ST_CONTAINS" => {
            let wkt_a = eval(0)?;
            let wkt_b = eval(1)?;
            let a = fydb_storage::spatial::st_geom_from_text(&wkt_a).ok()?;
            let b = fydb_storage::spatial::st_geom_from_text(&wkt_b).ok()?;
            Some(if fydb_storage::spatial::st_contains(&a, &b) { "1" } else { "0" }.to_string())
        }
        _ => {
            // Unknown function — return NULL
            None
        }
    }
}

fn json_extract_path(json_text: &str, path: &str) -> Option<String> {
    let value: JsonValue = serde_json::from_str(json_text).ok()?;
    let tokens = parse_json_path(path)?;
    let mut current = &value;
    for token in tokens {
        match token {
            JsonPathToken::Key(key) => {
                current = current.get(&key)?;
            }
            JsonPathToken::Index(index) => {
                current = current.get(index)?;
            }
        }
    }
    Some(serde_json::to_string(current).ok()?)
}

enum JsonPathToken {
    Key(String),
    Index(usize),
}

fn parse_json_path(path: &str) -> Option<Vec<JsonPathToken>> {
    let chars: Vec<char> = path.trim().chars().collect();
    if chars.first().copied()? != '$' {
        return None;
    }

    let mut i = 1usize;
    let mut tokens = Vec::new();
    while i < chars.len() {
        match chars[i] {
            '.' => {
                i += 1;
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                if start == i {
                    return None;
                }
                tokens.push(JsonPathToken::Key(chars[start..i].iter().collect()));
            }
            '[' => {
                i += 1;
                let start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                if start == i || i >= chars.len() || chars[i] != ']' {
                    return None;
                }
                let index: usize = chars[start..i].iter().collect::<String>().parse().ok()?;
                tokens.push(JsonPathToken::Index(index));
                i += 1;
            }
            c if c.is_whitespace() => {
                i += 1;
            }
            _ => return None,
        }
    }
    Some(tokens)
}

pub(crate) fn chrono_now() -> String {
    fydb_storage::now_mysql_timestamp()
}

pub(crate) fn days_to_ymd(days_since_epoch: i64) -> (i64, u32, u32) {
    fydb_storage::civil_from_days(days_since_epoch)
}

pub(crate) fn extract_date_part(s: String, part: usize) -> Option<String> {
    let date_str = s.split(' ').next().unwrap_or(&s);
    let parts: Vec<&str> = date_str.split('-').collect();
    parts.get(part).map(|p| p.parse::<i64>().unwrap_or(0).to_string())
}

pub(crate) fn extract_time_part(s: String, part: usize) -> Option<String> {
    let time_str = s.split(' ').nth(1).unwrap_or("00:00:00");
    let parts: Vec<&str> = time_str.split(':').collect();
    parts.get(part).map(|p| p.parse::<i64>().unwrap_or(0).to_string())
}

pub(crate) fn parse_date_days(s: &str) -> Option<i64> {
    let date_str = s.split(' ').next().unwrap_or(s);
    let parts: Vec<&str> = date_str.split('-').collect();
    if parts.len() < 3 { return None; }
    let y: i64 = parts[0].parse().ok()?;
    let m: u32 = parts[1].parse().ok()?;
    let d: u32 = parts[2].parse().ok()?;
    Some(fydb_storage::days_from_civil(y, m, d))
}

pub(crate) fn date_add_days(date_str: &str, days: i64) -> Option<String> {
    let d = parse_date_days(date_str)?;
    let new_days = d + days;
    let (y, m, d) = fydb_storage::civil_from_days(new_days);
    // Preserve time portion if present
    let time_part = date_str.split(' ').nth(1);
    if let Some(t) = time_part {
        Some(format!("{:04}-{:02}-{:02} {}", y, m, d, t))
    } else {
        Some(format!("{:04}-{:02}-{:02}", y, m, d))
    }
}

fn parse_interval_str(s: &str) -> Option<(i64, String)> {
    let parts: Vec<&str> = s.trim().splitn(2, char::is_whitespace).collect();
    if parts.len() == 2 {
        let val = parts[0].parse::<i64>().ok()?;
        Some((val, parts[1].trim().to_ascii_uppercase()))
    } else {
        None
    }
}

fn date_add_interval(date_str: &str, val: i64, unit: &str) -> Option<String> {
    match unit {
        "DAY" => date_add_days(date_str, val),
        "WEEK" => date_add_days(date_str, val * 7),
        "MONTH" => date_add_months(date_str, val),
        "YEAR" => date_add_months(date_str, val * 12),
        "HOUR" => date_add_seconds(date_str, val * 3600),
        "MINUTE" => date_add_seconds(date_str, val * 60),
        "SECOND" => date_add_seconds(date_str, val),
        _ => date_add_days(date_str, val), // fallback to days
    }
}

fn date_add_months(date_str: &str, months: i64) -> Option<String> {
    let date_part = date_str.split(' ').next().unwrap_or(date_str);
    let parts: Vec<&str> = date_part.split('-').collect();
    if parts.len() < 3 { return None; }
    let y: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let d: u32 = parts[2].parse().ok()?;

    let total_months = y * 12 + (m - 1) + months;
    let new_y = total_months.div_euclid(12);
    let new_m = (total_months.rem_euclid(12) + 1) as u32;

    // Clamp day to valid range for the new month
    let max_day = days_in_month(new_y, new_m);
    let new_d = d.min(max_day);

    let time_part = date_str.split(' ').nth(1);
    if let Some(t) = time_part {
        Some(format!("{:04}-{:02}-{:02} {}", new_y, new_m, new_d, t))
    } else {
        Some(format!("{:04}-{:02}-{:02}", new_y, new_m, new_d))
    }
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) { 29 } else { 28 },
        _ => 30,
    }
}

fn date_add_seconds(date_str: &str, secs: i64) -> Option<String> {
    let date_part = date_str.split(' ').next().unwrap_or(date_str);
    let time_str = date_str.split(' ').nth(1).unwrap_or("00:00:00");
    let tp: Vec<&str> = time_str.split(':').collect();
    let h: i64 = tp.first().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mi: i64 = tp.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let s: i64 = tp.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);

    let total_secs = h * 3600 + mi * 60 + s + secs;
    let extra_days = total_secs.div_euclid(86400);
    let day_secs = total_secs.rem_euclid(86400);
    let new_h = day_secs / 3600;
    let new_mi = (day_secs % 3600) / 60;
    let new_s = day_secs % 60;

    let dp: Vec<&str> = date_part.split('-').collect();
    if dp.len() < 3 { return None; }
    let y: i64 = dp[0].parse().ok()?;
    let m: u32 = dp[1].parse().ok()?;
    let d: u32 = dp[2].parse().ok()?;

    let days = fydb_storage::days_from_civil(y, m, d) + extra_days;
    let (ny, nm, nd) = fydb_storage::civil_from_days(days);
    Some(format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", ny, nm, nd, new_h, new_mi, new_s))
}

// ---------------------------------------------------------------------------
// P0 helper: multi-table JOIN (A JOIN B JOIN C ...)
// ---------------------------------------------------------------------------
pub(crate) fn multi_join_table_resultset(
    state: &ServerState,
    session: &mut SessionState,
    left_name: &ObjectName,
    base_alias: Option<&str>,
    joins: &[SelectJoin],
    selected_columns: &[SelectProjection],
    predicates: &[Predicate],
    order_by: &[OrderBy],
    limit: Option<usize>,
    distinct: bool,
) -> Result<TextResultset, ProtocolError> {
    // Start with: load first (left) table
    let (left_schema, left_table_name) = resolve_object_name(session, left_name)?;
    check_privilege(state, session, Privilege::Select, &left_schema, &left_table_name)?;

    // Build alias -> actual_table_name map for ON clause column resolution
    // Keys are lowercase so lookups are case-insensitive
    let mut alias_map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    if let Some(alias) = base_alias {
        alias_map.insert(alias.to_ascii_lowercase(), left_table_name.clone());
    }
    for join in joins {
        let join_actual = join.name.name.clone();
        if let Some(a) = &join.alias {
            alias_map.insert(a.to_ascii_lowercase(), join_actual);
        }
    }

    // Helper: if col_name is alias-qualified (e.g. "u.id"), resolve alias to table name → "users.id"
    let resolve_alias_col = |col_name: &str| -> String {
        if let Some((prefix, bare)) = col_name.rsplit_once('.') {
            if let Some(actual_table) = alias_map.get(&prefix.to_ascii_lowercase()) {
                return format!("{}.{}", actual_table, bare);
            }
        }
        col_name.to_string()
    };

    // Check if this is a user view, expand if so
    let left_table = load_table_or_view(state, session, &left_schema, &left_table_name)?;
    let mut combined_columns: Vec<ColumnCatalog> = left_table.columns.iter().map(|c| {
        let mut qc = c.clone();
        qc.name = format!("{}.{}", left_table_name, c.name);
        qc
    }).collect();
    // Rows as Option<String> to support LEFT JOIN NULLs
    let mut joined_rows: Vec<Vec<Option<String>>> = left_table.rows.iter().map(|row| {
        row.values.iter().cloned().map(Some).collect()
    }).collect();

    // Iteratively join each table
    for join in joins {
        let (right_schema, right_table_name) = resolve_object_name(session, &join.name)?;
        check_privilege(state, session, Privilege::Select, &right_schema, &right_table_name)?;
        let right_table = load_table_or_view(state, session, &right_schema, &right_table_name)?;

        // Resolve alias-qualified column names in the ON clause
        let left_col_resolved = resolve_alias_col(&join.left_column);
        let right_col_resolved = resolve_alias_col(&join.right_column);

        let left_col_needle = left_col_resolved.rsplit_once('.').map(|(_, s)| s).unwrap_or(&left_col_resolved);
        let left_col_table = left_col_resolved.rsplit_once('.').map(|(t, _)| t);
        let left_join_index = combined_columns.iter().position(|c| {
            // c.name is like "tablename.colname"
            if c.name.eq_ignore_ascii_case(&left_col_resolved) {
                return true;
            }
            if let Some((tbl, col)) = c.name.rsplit_once('.') {
                if col.eq_ignore_ascii_case(left_col_needle) {
                    // if join specifies table, verify it matches
                    if let Some(tbl_hint) = left_col_table {
                        return tbl.eq_ignore_ascii_case(tbl_hint);
                    }
                    return true;
                }
            }
            false
        }).ok_or_else(|| ProtocolError::new(
            1054, SQLSTATE_UNKNOWN_COLUMN,
            format!("Unknown column '{}' in JOIN", join.left_column),
        ))?;

        let right_col_needle = right_col_resolved.rsplit_once('.').map(|(_, s)| s).unwrap_or(&right_col_resolved);
        let right_join_index = right_table.columns.iter().position(|c| {
            let bare = c.name.rsplit_once('.').map(|(_, s)| s).unwrap_or(&c.name);
            bare.eq_ignore_ascii_case(right_col_needle)
            || c.name.eq_ignore_ascii_case(&right_col_resolved)
        }).ok_or_else(|| ProtocolError::new(
            1054, SQLSTATE_UNKNOWN_COLUMN,
            format!("Unknown column '{}' in JOIN", join.right_column),
        ))?;

        // Build hash map for right table on join column
        let mut right_by_key: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (idx, row) in right_table.rows.iter().enumerate() {
            if let Some(val) = row.values.get(right_join_index) {
                right_by_key.entry(val.to_ascii_lowercase()).or_default().push(idx);
            }
        }

        let right_col_count = right_table.columns.len();
        let mut new_rows = Vec::new();
        for left_row in &joined_rows {
            let left_key = left_row.get(left_join_index)
                .and_then(|v| v.as_ref())
                .map(|v| v.to_ascii_lowercase())
                .unwrap_or_default();

            let right_indices = right_by_key.get(&left_key);
            let mut matched = false;

            if let Some(indices) = right_indices {
                for &idx in indices {
                    let right_row = &right_table.rows[idx];
                    let mut row = left_row.clone();
                    row.extend(right_row.values.iter().cloned().map(Some));
                    new_rows.push(row);
                    matched = true;
                }
            }

            if !matched && join.join_type == SelectJoinType::Left {
                let mut row = left_row.clone();
                row.extend((0..right_col_count).map(|_| None));
                new_rows.push(row);
            }
        }
        joined_rows = new_rows;

        // Extend combined columns
        for c in &right_table.columns {
            let mut qc = c.clone();
            qc.name = format!("{}.{}", right_table_name, c.name);
            combined_columns.push(qc);
        }
    }

    // Rewrite alias-qualified column names in selected_columns to actual-table-qualified names
    // so that project_optional_text_resultset can find them in combined_columns.
    let rewritten_selected: Vec<SelectProjection> = selected_columns.iter().map(|sc| {
        let resolved_name = resolve_alias_col(&sc.name);
        SelectProjection { name: resolved_name, ..sc.clone() }
    }).collect();

    let rewritten_predicates: Vec<Predicate> = predicates
        .iter()
        .map(|predicate| Predicate {
            column: resolve_alias_col(&predicate.column),
            ..predicate.clone()
        })
        .collect();

    // Apply WHERE predicates
    let mut filtered = filter_optional_text_rows_by_predicates(&combined_columns, &joined_rows, &rewritten_predicates)?;

    // Rewrite alias-qualified column names in ORDER BY
    let rewritten_order_by: Vec<OrderBy> = order_by.iter().map(|ob| {
        OrderBy {
            column: resolve_alias_col(&ob.column),
            descending: ob.descending,
        }
    }).collect();

    // Sort
    sort_optional_text_rows(&combined_columns, &mut filtered, &rewritten_order_by)?;
    // Limit
    apply_limit(&mut filtered, limit);

    // Project using rewritten column names (aliases resolved to actual table names)
    let mut result = if has_expr_projections(&rewritten_selected) {
        project_optional_with_expressions("", "", &combined_columns, &filtered, &rewritten_selected)?
    } else {
        project_optional_text_resultset("", "", &combined_columns, &filtered, &rewritten_selected)?
    };

    // Restore original column aliases in result headers (use original sc.alias or sc.name)
    for (i, col_def) in result.columns.iter_mut().enumerate() {
        if let Some(sc) = selected_columns.get(i) {
            let label = sc.alias.as_ref().unwrap_or(&sc.name);
            col_def.name = label.clone();
        }
    }

    if distinct {
        dedup_resultset(&mut result);
    }

    Ok(result)
}

pub(crate) fn project_optional_with_expressions(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    rows: &[Vec<Option<String>>],
    selected_columns: &[SelectProjection],
) -> Result<TextResultset, ProtocolError> {
    if selected_columns.is_empty() {
        return project_optional_text_resultset(schema, table_name, columns, rows, selected_columns);
    }
    let result_columns: Vec<ColumnDefinition> = selected_columns.iter().map(|sc| {
        let label = sc.alias.as_ref().unwrap_or(&sc.name).clone();
        ColumnDefinition::string(schema, table_name, &label)
    }).collect();
    let result_rows: Vec<Vec<Option<String>>> = rows.iter().map(|row| {
        // Build a fake Row for evaluate_expr
        let fake_row = Row {
            values: row.iter().map(|v| v.clone().unwrap_or_default()).collect(),
            row_id: 0,
            created_transaction_id: 0,
            deleted_transaction_id: None,
            previous_version_row_id: None,
            lsn: 0,
        };
        selected_columns.iter().map(|sc| {
            if let Some(expr) = &sc.expr {
                evaluate_expr(expr, columns, &fake_row)
            } else {
                resolve_column_value_optional(columns, row, &sc.name)
            }
        }).collect()
    }).collect();
    Ok(TextResultset { columns: result_columns, rows: result_rows })
}

pub(crate) fn resolve_column_value_optional(columns: &[ColumnCatalog], row: &[Option<String>], col_name: &str) -> Option<String> {
    if let Some(idx) = columns.iter().position(|c| c.name.eq_ignore_ascii_case(col_name)) {
        return row.get(idx).and_then(|v| v.clone());
    }
    if let Some((_table, col)) = col_name.rsplit_once('.') {
        if let Some(idx) = columns.iter().position(|c| c.name.eq_ignore_ascii_case(col)) {
            return row.get(idx).and_then(|v| v.clone());
        }
    }
    if let Some(idx) = columns.iter().position(|c| {
        c.name.rsplit_once('.').is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(col_name))
    }) {
        return row.get(idx).and_then(|v| v.clone());
    }
    None
}

// ---------------------------------------------------------------------------
// P0 helper: load a table (or expand a view and return virtual table)
// ---------------------------------------------------------------------------
pub(crate) fn load_table_or_view(
    state: &ServerState,
    session: &mut SessionState,
    schema: &str,
    table_name: &str,
) -> Result<TableCatalog, ProtocolError> {
    // Check if it's a view first
    let view_body = state.read_catalog(session, |catalog| {
        Ok(catalog.get_view(schema, table_name).map(|s| s.to_string()))
    })?;

    if let Some(body) = view_body {
        // Execute the view SQL, convert result set to a virtual TableCatalog
        let result = execute_query(state, session, &body)?;
        match result {
            ExecutionOutcome::Resultset(rs) => {
                let columns: Vec<ColumnCatalog> = rs.columns.iter().map(|c| ColumnCatalog {
                    name: c.name.clone(),
                    data_type: "VARCHAR(255)".to_string(),
                    nullable: true,
                    default_value: None,
                    auto_increment: false,
                }).collect();
                let rows: Vec<Row> = rs.rows.iter().enumerate().map(|(i, row)| Row {
                    values: row.iter().map(|v| v.clone().unwrap_or_default()).collect(),
                    row_id: i as u64,
                    created_transaction_id: 0,
                    deleted_transaction_id: None,
                    previous_version_row_id: None,
                    lsn: 0,
                }).collect();
                // Reconstruct virtual indexes from the executed resultset's column flags.
                // This propagates PK info from the underlying table to the view.
                let pk_columns: Vec<String> = rs.columns.iter()
                    .filter(|c| c.flags & column_flags::PRI_KEY != 0)
                    .map(|c| c.name.clone())
                    .collect();
                let indexes = if pk_columns.is_empty() {
                    Vec::new()
                } else {
                    vec![IndexCatalog {
                        name: "PRIMARY".to_string(),
                        columns: pk_columns,
                        unique: true,
                        entries: Default::default(),
                        btree: None,
                    }]
                };
                Ok(TableCatalog {
                    name: table_name.to_string(),
                    columns,
                    indexes,
                    next_row_id: rows.len() as u64,
                    rows,
                    rows_loaded: true,
                    heap_path: None,
                    partition_spec: None,
                    comment: None,
                    created_at: None,
                    updated_at: None,
                })
            }
            _ => Err(ProtocolError::new(1356, SQLSTATE_GENERAL_ERROR, "View did not produce a result set")),
        }
    } else {
        // Load actual table from catalog
        state.read_catalog(session, |catalog| {
            catalog
                .scan_rows_with_predicates(schema, table_name, &[])
                .map(|sr| sr.table)
                .map_err(map_catalog_error)
        })
    }
}
