#[allow(unused_imports)]
use super::ast::*;

/// The internal sentinel value used to represent SQL NULL inside row values.
/// Must match `fydb_storage::NULL_SENTINEL`.
const NULL_SENTINEL: &str = "\0";

/// Remove trailing semicolon and surrounding whitespace.
pub fn trim_statement_ending(sql: &str) -> String {
    strip_mysql_comments(sql)
        .trim()
        .trim_end_matches(';')
        .trim()
        .to_string()
}

fn strip_mysql_comments(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        match ch {
            '\'' | '"' | '`' => {
                out.push(ch);
                i += 1;
                while i < chars.len() {
                    let inner = chars[i];
                    out.push(inner);
                    i += 1;
                    if inner == '\\' && i < chars.len() {
                        out.push(chars[i]);
                        i += 1;
                        continue;
                    }
                    if inner == ch {
                        break;
                    }
                }
            }
            '/' if i + 1 < chars.len() && chars[i + 1] == '*' => {
                i += 2;
                while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                if i + 1 < chars.len() {
                    i += 2;
                }
                out.push(' ');
            }
            '#' => {
                i += 1;
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                out.push(' ');
            }
            '-' if i + 2 < chars.len()
                && chars[i + 1] == '-'
                && chars[i + 2].is_whitespace() =>
            {
                i += 3;
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                out.push(' ');
            }
            _ => {
                out.push(ch);
                i += 1;
            }
        }
    }

    out
}

/// Strip backtick/quote wrapping from an identifier token.
pub fn normalize_identifier(token: &str) -> String {
    strip_identifier_quotes(token)
}

/// Return true if `input` (case-insensitive) starts with the given sequence of words.
pub fn starts_with_words(input: &str, words: &[&str]) -> bool {
    let upper = input.to_ascii_uppercase();
    let mut rest = upper.trim_start();
    for word in words.iter() {
        rest = rest.trim_start();
        if rest.len() < word.len() {
            return false;
        }
        // 关键字都是ASCII，若字节边界不合法说明rest开头是多字节字符，肯定不匹配
        if !rest.is_char_boundary(word.len()) {
            return false;
        }
        if !rest[..word.len()].eq_ignore_ascii_case(word) {
            return false;
        }
        let after = &rest[word.len()..];
        if !after.is_empty() {
            let nc = after.chars().next().unwrap();
            if nc.is_alphanumeric() || nc == '_' {
                return false;
            }
        }
        rest = after;
    }
    true
}

/// Find byte offset of `keyword` in `input`, ignoring quoted sections.
/// Keyword is matched case-insensitively and must be at a word boundary.
pub fn find_keyword_outside_quotes(input: &str, keyword: &str) -> Option<usize> {
    let kw_upper = keyword.to_ascii_uppercase();
    let kw_bytes = kw_upper.as_bytes();
    let klen = kw_bytes.len();
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        // ASCII quotes: single byte, so safe to check byte directly
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            i += 1;
            while i < n {
                let c2 = bytes[i];
                if c2 == b'\\' { i += 2; continue; }
                if c2 == b { i += 1; break; }
                i += 1;
            }
            continue;
        }
        if i + klen <= n {
            if bytes[i..i + klen].iter().zip(kw_bytes.iter()).all(|(a, b)| a.to_ascii_uppercase() == *b) {
                let before_ok = i == 0 || {
                    // Check the byte before is ASCII and is a word boundary
                    let prev = bytes[i - 1];
                    !prev.is_ascii_alphanumeric() && prev != b'_'
                };
                let after_ok = i + klen >= n || {
                    let next = bytes[i + klen];
                    !next.is_ascii_alphanumeric() && next != b'_'
                };
                if before_ok && after_ok {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

/// Find byte offset of operator character `op` in `input`, ignoring quoted sections.
/// `op` must be an ASCII character.
pub fn find_operator_outside_quotes(input: &str, op: char) -> Option<usize> {
    debug_assert!(op.is_ascii(), "find_operator_outside_quotes only supports ASCII operators");
    let op_byte = op as u8;
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            i += 1;
            while i < n {
                let c2 = bytes[i];
                if c2 == b'\\' { i += 2; continue; }
                if c2 == b { i += 1; break; }
                i += 1;
            }
            continue;
        }
        if b == op_byte {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Find a comparison operator outside quoted sections.
/// Returns (operator, start_offset, end_offset).
pub fn find_comparison_operator_outside_quotes(input: &str) -> Option<(PredicateOperator, usize, usize)> {
    let upper = input.to_ascii_uppercase();
    // Check text-based operators first
    if let Some(pos) = find_keyword_outside_quotes(&upper, "IS NOT NULL") {
        return Some((PredicateOperator::IsNotNull, pos, pos + "IS NOT NULL".len()));
    }
    if let Some(pos) = find_keyword_outside_quotes(&upper, "IS NULL") {
        return Some((PredicateOperator::IsNull, pos, pos + "IS NULL".len()));
    }
    if let Some(pos) = find_keyword_outside_quotes(&upper, "NOT LIKE") {
        return Some((PredicateOperator::NotLike, pos, pos + "NOT LIKE".len()));
    }
    if let Some(pos) = find_keyword_outside_quotes(&upper, "LIKE") {
        return Some((PredicateOperator::Like, pos, pos + "LIKE".len()));
    }

    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            i += 1;
            while i < n {
                let c2 = bytes[i];
                if c2 == b'\\' { i += 2; continue; }
                if c2 == b { i += 1; break; }
                i += 1;
            }
            continue;
        }
        if i + 1 < n {
            if bytes[i] == b'<' && bytes[i+1] == b'=' {
                return Some((PredicateOperator::Lte, i, i+2));
            }
            if bytes[i] == b'>' && bytes[i+1] == b'=' {
                return Some((PredicateOperator::Gte, i, i+2));
            }
            if bytes[i] == b'<' && bytes[i+1] == b'>' {
                return Some((PredicateOperator::NotEq, i, i+2));
            }
            if bytes[i] == b'!' && bytes[i+1] == b'=' {
                return Some((PredicateOperator::NotEq, i, i+2));
            }
        }
        match b {
            b'=' => return Some((PredicateOperator::Eq, i, i+1)),
            b'<' => return Some((PredicateOperator::Lt, i, i+1)),
            b'>' => return Some((PredicateOperator::Gt, i, i+1)),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Split `input` on `delimiter` at the top level (not inside parentheses or quotes).
pub fn split_top_level(input: &str, delimiter: char) -> Vec<String> {
    let mut result = Vec::new();
    let mut depth: i32 = 0;
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\'' || ch == '"' || ch == '`' {
            let quote = ch;
            current.push(ch);
            loop {
                match chars.next() {
                    None => break,
                    Some(c) => {
                        current.push(c);
                        if c == '\\' {
                            if let Some(nc) = chars.next() {
                                current.push(nc);
                            }
                        } else if c == quote {
                            break;
                        }
                    }
                }
            }
        } else if ch == '(' {
            depth += 1;
            current.push(ch);
        } else if ch == ')' {
            depth -= 1;
            current.push(ch);
        } else if ch == delimiter && depth == 0 {
            result.push(current.trim().to_string());
            current = String::new();
        } else {
            current.push(ch);
        }
    }
    let last = current.trim().to_string();
    if !last.is_empty() {
        result.push(last);
    }
    result
}

/// Split `input` on `keyword` at top level (not inside quotes).
pub fn split_keyword_outside_quotes(input: &str, keyword: &str) -> Vec<String> {
    let kw_upper = keyword.to_ascii_uppercase();
    let klen = keyword.len();
    let mut result = Vec::new();
    let mut start = 0;
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            i += 1;
            while i < n {
                let c2 = bytes[i];
                if c2 == b'\\' { i += 2; continue; }
                if c2 == b { i += 1; break; }
                i += 1;
            }
            continue;
        }
        if i + klen <= n {
            if bytes[i..i + klen].iter().zip(kw_upper.as_bytes().iter()).all(|(a, b)| a.to_ascii_uppercase() == *b) {
                let before_ok = i == 0 || {
                    let b = bytes[i-1];
                    !b.is_ascii_alphanumeric() && b != b'_'
                };
                let after_ok = i + klen >= n || {
                    let a = bytes[i + klen];
                    !a.is_ascii_alphanumeric() && a != b'_'
                };
                if before_ok && after_ok {
                    result.push(input[start..i].trim().to_string());
                    start = i + klen;
                    i = start;
                    continue;
                }
            }
        }
        i += 1;
    }
    result.push(input[start..].trim().to_string());
    result
}

/// Like `split_keyword_outside_quotes` with "AND", but does NOT split on the AND
/// that is part of a `BETWEEN low AND high` expression.
/// Split a WHERE clause text by top-level OR (outside quotes/parens, not inside BETWEEN...AND).
/// Returns vector of OR branch strings.
pub fn split_or_clauses(input: &str) -> Vec<String> {
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut result = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut paren_depth: usize = 0;

    while i < n {
        let ch = bytes[i];
        // Skip quoted sections
        if ch == b'\'' || ch == b'"' || ch == b'`' {
            let q = ch;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' { i += 2; continue; }
                if bytes[i] == q { i += 1; break; }
                i += 1;
            }
            continue;
        }
        // Track parens
        if ch == b'(' { paren_depth += 1; i += 1; continue; }
        if ch == b')' { paren_depth = paren_depth.saturating_sub(1); i += 1; continue; }
        // Only split at top level (not inside parens)
        if paren_depth == 0 {
            let kw_or = b"OR";
            if i + kw_or.len() <= n {
                let matches = bytes[i..i + kw_or.len()]
                    .iter()
                    .zip(kw_or.iter())
                    .all(|(a, b)| a.to_ascii_uppercase() == *b);
                if matches {
                    let before_ok = i == 0 || { let b = bytes[i-1]; !b.is_ascii_alphanumeric() && b != b'_' };
                    let after_ok = i + kw_or.len() >= n || { let a = bytes[i + kw_or.len()]; !a.is_ascii_alphanumeric() && a != b'_' };
                    if before_ok && after_ok {
                        let chunk = input[start..i].trim().to_string();
                        if !chunk.is_empty() {
                            result.push(chunk);
                        }
                        i += kw_or.len();
                        while i < n && bytes[i].is_ascii_whitespace() { i += 1; }
                        start = i;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }

    let last = input[start..].trim().to_string();
    if !last.is_empty() {
        result.push(last);
    }
    result
}

fn split_and_clauses_between_aware(input: &str) -> Vec<String> {
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut result = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut in_between = false; // set after seeing BETWEEN, cleared after its AND
    let mut paren_depth = 0_i32;

    while i < n {
        let ch = bytes[i];
        // Skip quoted sections
        if ch == b'\'' || ch == b'"' || ch == b'`' {
            let q = ch;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' { i += 2; continue; }
                if bytes[i] == q { i += 1; break; }
                i += 1;
            }
            continue;
        }

        if ch == b'(' {
            paren_depth += 1;
            i += 1;
            continue;
        }
        if ch == b')' {
            if paren_depth > 0 {
                paren_depth -= 1;
            }
            i += 1;
            continue;
        }

        if paren_depth > 0 {
            i += 1;
            continue;
        }

        // Check for BETWEEN keyword
        let kw_between = b"BETWEEN";
        if !in_between && i + kw_between.len() <= n {
            let matches = bytes[i..i + kw_between.len()]
                .iter()
                .zip(kw_between.iter())
                .all(|(a, b)| a.to_ascii_uppercase() == *b);
            if matches {
                let before_ok = i == 0 || { let b = bytes[i-1]; !b.is_ascii_alphanumeric() && b != b'_' };
                let after_ok = i + kw_between.len() >= n || { let a = bytes[i + kw_between.len()]; !a.is_ascii_alphanumeric() && a != b'_' };
                if before_ok && after_ok {
                    in_between = true;
                    i += kw_between.len();
                    continue;
                }
            }
        }

        // Check for AND keyword
        let kw_and = b"AND";
        if i + kw_and.len() <= n {
            let matches = bytes[i..i + kw_and.len()]
                .iter()
                .zip(kw_and.iter())
                .all(|(a, b)| a.to_ascii_uppercase() == *b);
            if matches {
                let before_ok = i == 0 || { let b = bytes[i-1]; !b.is_ascii_alphanumeric() && b != b'_' };
                let after_ok = i + kw_and.len() >= n || { let a = bytes[i + kw_and.len()]; !a.is_ascii_alphanumeric() && a != b'_' };
                if before_ok && after_ok {
                    if in_between {
                        // This AND is the BETWEEN separator; consume it, clear state
                        in_between = false;
                        i += kw_and.len();
                    } else {
                        // Real AND separator: split here
                        let chunk = input[start..i].trim().to_string();
                        if !chunk.is_empty() {
                            result.push(chunk);
                        }
                        i += kw_and.len();
                        // skip whitespace
                        while i < n && bytes[i].is_ascii_whitespace() { i += 1; }
                        start = i;
                    }
                    continue;
                }
            }
        }

        i += 1;
    }

    let last = input[start..].trim().to_string();
    if !last.is_empty() {
        result.push(last);
    }
    result
}

/// Parse `[schema.]name` object name, stripping quotes from each part.
pub fn parse_object_name(input: &str) -> Option<ObjectName> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    // Find a dot that's outside quotes
    let dot_pos = find_operator_outside_quotes(input, '.');
    if let Some(pos) = dot_pos {
        let schema_raw = input[..pos].trim();
        let name_raw = input[pos + 1..].trim();
        if schema_raw.is_empty() || name_raw.is_empty() {
            return None;
        }
        let schema = strip_identifier_quotes(schema_raw);
        let name = strip_identifier_quotes(name_raw);
        if schema.is_empty() || name.is_empty() {
            return None;
        }
        Some(ObjectName { schema: Some(schema), name })
    } else {
        let name = strip_identifier_quotes(input);
        if name.is_empty() {
            return None;
        }
        Some(ObjectName { schema: None, name })
    }
}

/// Strip a trailing table alias from a table reference, e.g. `"orders o"` → `"orders"`,
/// `"orders AS o"` → `"orders"`, `"schema.t t"` → `"schema.t"`, `"orders"` → `"orders"`.
/// Extract the alias from a `table [AS] alias` string, returning None if no alias.
fn get_table_alias(input: &str) -> Option<String> {
    let s = input.trim();
    let upper = s.to_ascii_uppercase();
    let bytes = s.as_bytes();
    let uper_bytes = upper.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            let q = b;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' { i += 2; continue; }
                if bytes[i] == q { i += 1; break; }
                i += 1;
            }
            continue;
        }
        if i + 2 <= n && uper_bytes[i] == b'A' && uper_bytes[i + 1] == b'S' {
            let before_ok = i == 0 || (!bytes[i-1].is_ascii_alphanumeric() && bytes[i-1] != b'_');
            let after_ok = i + 2 >= n || (!bytes[i+2].is_ascii_alphanumeric() && bytes[i+2] != b'_');
            if before_ok && after_ok {
                let alias_str = s[i + 2..].trim();
                return if alias_str.is_empty() { None } else { Some(alias_str.to_string()) };
            }
        }
        if b.is_ascii_whitespace() {
            let alias_str = s[i + 1..].trim();
            return if alias_str.is_empty() { None } else { Some(alias_str.to_string()) };
        }
        i += 1;
    }
    None
}

fn strip_table_alias(input: &str) -> &str {
    let s = input.trim();
    let upper = s.to_ascii_uppercase();
    // Handle AS alias: take everything before AS
    let bytes = s.as_bytes();
    let uper_bytes = upper.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        let b = bytes[i];
        // Skip quoted sections
        if b == b'\'' || b == b'"' || b == b'`' {
            let q = b;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' { i += 2; continue; }
                if bytes[i] == q { i += 1; break; }
                i += 1;
            }
            continue;
        }
        // Check for AS keyword
        if i + 2 <= n && uper_bytes[i] == b'A' && uper_bytes[i+1] == b'S' {
            let before_ok = i == 0 || !bytes[i-1].is_ascii_alphanumeric() && bytes[i-1] != b'_';
            let after_ok = i + 2 >= n || !bytes[i+2].is_ascii_alphanumeric() && bytes[i+2] != b'_';
            if before_ok && after_ok {
                return s[..i].trim();
            }
        }
        // Check for whitespace followed by an identifier (alias without AS)
        if b.is_ascii_whitespace() {
            return s[..i].trim();
        }
        i += 1;
    }
    s
}

/// Remove surrounding backticks, single quotes, or double quotes from an identifier.
pub fn strip_identifier_quotes(input: &str) -> String {
    let input = input.trim();
    if input.len() >= 2 {
        let first = input.chars().next().unwrap();
        let last = input.chars().last().unwrap();
        if (first == '`' && last == '`')
            || (first == '"' && last == '"')
            || (first == '\'' && last == '\'')
        {
            return input[1..input.len()-1].to_string();
        }
    }
    input.to_string()
}

/// Strip surrounding single or double quotes from a string literal, unescaping content.
pub fn strip_quotes(input: &str) -> String {
    let input = input.trim();
    if input.len() >= 2 {
        let first = input.chars().next().unwrap();
        let last = input.chars().last().unwrap();
        if (first == '\'' && last == '\'') || (first == '"' && last == '"') {
            let inner = &input[1..input.len()-1];
            return inner
                .replace("\\'", "'")
                .replace("\\\"", "\"")
                .replace("\\\\", "\\")
                .replace("\\n", "\n")
                .replace("\\r", "\r")
                .replace("\\t", "\t");
        }
    }
    input.to_string()
}

/// Decode a quoted string literal (returns unquoted, unescaped content).
pub fn decode_literal(input: &str) -> String {
    strip_quotes(input)
}

/// Decode either a quoted identifier/literal or a bare identifier.
pub fn decode_identifier_or_literal(input: &str) -> String {
    let t = input.trim();
    // SQL NULL keyword → NULL sentinel (distinguishable from empty string)
    if t.eq_ignore_ascii_case("null") {
        return NULL_SENTINEL.to_string();
    }
    if t.len() >= 2 {
        let first = t.chars().next().unwrap();
        let last = t.chars().last().unwrap();
        if (first == '\'' && last == '\'') || (first == '"' && last == '"') {
            return strip_quotes(t);
        }
    }
    strip_identifier_quotes(t)
}

/// Parse column spec: `name type [NOT NULL|NULL] [DEFAULT val] [PRIMARY KEY] [AUTO_INCREMENT] [COMMENT '...']`
pub fn parse_column_spec(input: &str) -> Option<ColumnSpec> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let upper = input.to_ascii_uppercase();
    // Skip constraint declarations
    if upper.starts_with("PRIMARY KEY")
        || upper.starts_with("UNIQUE KEY")
        || upper.starts_with("UNIQUE INDEX")
        || upper.starts_with("KEY ")
        || upper.starts_with("INDEX ")
        || upper.starts_with("FULLTEXT")
        || upper.starts_with("CONSTRAINT ")
        || upper.starts_with("CHECK ")
    {
        return None;
    }

    // First token = column name
    let mut rest = input;
    let name_end = if input.starts_with('`') || input.starts_with('"') || input.starts_with('\'') {
        let q = input.chars().next().unwrap();
        let after = &input[1..];
        if let Some(p) = after.find(q) { p + 2 } else { return None; }
    } else {
        input.find(|c: char| c.is_whitespace()).unwrap_or(input.len())
    };

    let name = strip_identifier_quotes(input[..name_end].trim());
    if name.is_empty() {
        return None;
    }
    rest = input[name_end..].trim_start();

    // Parse data type: up to first constraint keyword
    let stop_keywords = ["NOT NULL", "NULL", "DEFAULT", "PRIMARY KEY", "UNIQUE", "AUTO_INCREMENT", "COMMENT", "REFERENCES", "CHECK", "ON UPDATE", "FIRST", "AFTER"];
    let mut type_end = rest.len();
    let rest_upper = rest.to_ascii_uppercase();
    for kw in &stop_keywords {
        // Find as a whole word
        let mut search_start = 0;
        while let Some(pos) = rest_upper[search_start..].find(kw) {
            let abs_pos = search_start + pos;
            let before_ok = abs_pos == 0 || !rest_upper.as_bytes()[abs_pos-1].is_ascii_alphanumeric();
            let after_end = abs_pos + kw.len();
            let after_ok = after_end >= rest_upper.len() || !rest_upper.as_bytes()[after_end].is_ascii_alphanumeric();
            if before_ok && after_ok {
                if abs_pos < type_end {
                    type_end = abs_pos;
                }
                break;
            }
            search_start = abs_pos + 1;
        }
    }
    let data_type = rest[..type_end].trim().to_string();
    let constraints = rest[type_end..].trim().to_ascii_uppercase();

    let primary_key = constraints.contains("PRIMARY KEY");
    let nullable = !constraints.contains("NOT NULL") && !primary_key;

    // Parse DEFAULT value
    let default_value = if let Some(def_pos) = rest_upper.find("DEFAULT") {
        let after_def = rest[def_pos + "DEFAULT".len()..].trim_start();
        // Read value token
        let val = extract_first_value_token(after_def);
        if val.is_empty() { None } else { Some(decode_identifier_or_literal(&val)) }
    } else {
        None
    };

    let auto_increment = constraints.contains("AUTO_INCREMENT");
    let unique = constraints.contains("UNIQUE");

    Some(ColumnSpec { name, data_type, nullable, default_value, primary_key, auto_increment, unique })
}

/// Extract FIRST/AFTER column position from the raw column definition text.
/// Looks for FIRST or AFTER <column> at the end of the constraints.
pub fn parse_column_position(input: &str) -> Option<ColumnPosition> {
    let upper = input.trim().to_ascii_uppercase();
    // Check for trailing FIRST keyword
    if upper.ends_with("FIRST") {
        let prefix_len = upper.len() - 5;
        if prefix_len == 0 || upper.as_bytes()[prefix_len - 1].is_ascii_whitespace() {
            return Some(ColumnPosition::First);
        }
    }
    // Check for trailing AFTER <column>
    if let Some(pos) = upper.rfind("AFTER ") {
        let before_ok = pos == 0 || upper.as_bytes()[pos - 1].is_ascii_whitespace();
        if before_ok {
            let after_col = input[pos + "AFTER ".len()..].trim();
            let col_name = strip_identifier_quotes(after_col.trim_end_matches(|c: char| c == ';' || c.is_whitespace()));
            if !col_name.is_empty() {
                return Some(ColumnPosition::After(col_name));
            }
        }
    }
    None
}

/// Extract first value token (quoted string or bare word, stopping at space/comma/paren).
pub fn extract_first_value_token(input: &str) -> String {
    let input = input.trim_start();
    if input.is_empty() {
        return String::new();
    }
    let first = input.chars().next().unwrap();
    if first == '\'' || first == '"' {
        let quote_byte = first as u8;
        let bytes = input.as_bytes();
        let mut i = 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' { i += 2; continue; }
            if bytes[i] == quote_byte { i += 1; break; }
            i += 1;
        }
        return input[..i].to_string();
    }
    let end = input.find(|c: char| c.is_whitespace() || c == ',' || c == ')' || c == ';')
        .unwrap_or(input.len());
    input[..end].to_string()
}

/// Parse isolation level specification.
pub fn parse_isolation_level_spec(input: &str) -> Option<IsolationLevelSpec> {
    let upper = input.trim().to_ascii_uppercase();
    let upper = upper
        .trim_start_matches("TRANSACTION ISOLATION LEVEL ")
        .trim_start_matches("SESSION TRANSACTION ISOLATION LEVEL ")
        .trim_start_matches("ISOLATION LEVEL ")
        .trim();
    match upper {
        "READ COMMITTED" => Some(IsolationLevelSpec::ReadCommitted),
        "REPEATABLE READ" => Some(IsolationLevelSpec::RepeatableRead),
        _ => None,
    }
}

/// Parse `idx_name (col1, col2)` -> (name, columns).
pub fn parse_alter_table_index_definition(input: &str) -> Option<(String, Vec<String>)> {
    let input = input.trim();
    let open = input.find('(')?;
    let close = input.rfind(')')?;
    if close <= open {
        return None;
    }
    let name_raw = input[..open].trim();
    let cols_str = &input[open + 1..close];
    let cols: Vec<String> = split_top_level(cols_str, ',')
        .into_iter()
        .map(|s| {
            let s = s.trim().to_string();
            // strip length hints like col(10)
            let s = if let Some(pos) = s.find('(') { s[..pos].trim().to_string() } else { s };
            strip_identifier_quotes(&s)
        })
        .filter(|s| !s.is_empty())
        .collect();
    if cols.is_empty() {
        return None;
    }
    Some((strip_identifier_quotes(name_raw), cols))
}

/// Parse a CREATE TABLE index constraint like `UNIQUE KEY idx (col1)` or `KEY idx (col)`.
pub fn parse_create_table_index_constraint(input: &str, unique: bool) -> Option<CreateTableIndexSpec> {
    let upper = input.trim().to_ascii_uppercase();
    let is_unique = upper.starts_with("UNIQUE KEY ")
        || upper.starts_with("UNIQUE INDEX ")
        || upper.starts_with("UNIQUE (");
    let is_fulltext = upper.starts_with("FULLTEXT KEY ") || upper.starts_with("FULLTEXT INDEX ") || upper.starts_with("FULLTEXT (");
    let is_key = upper.starts_with("KEY ") || upper.starts_with("INDEX ");
    if !is_unique && !is_key && !is_fulltext {
        return None;
    }
    if unique && !is_unique {
        return None;
    }
    if !unique && is_unique {
        // Still parse unique indexes regardless of flag to avoid double-handling
    }

    let stripped = if upper.starts_with("UNIQUE KEY ") {
        input["UNIQUE KEY ".len()..].trim()
    } else if upper.starts_with("UNIQUE INDEX ") {
        input["UNIQUE INDEX ".len()..].trim()
    } else if upper.starts_with("UNIQUE (") {
        input["UNIQUE ".len()..].trim()
    } else if upper.starts_with("FULLTEXT KEY ") {
        input["FULLTEXT KEY ".len()..].trim()
    } else if upper.starts_with("FULLTEXT INDEX ") {
        input["FULLTEXT INDEX ".len()..].trim()
    } else if upper.starts_with("FULLTEXT (") {
        input["FULLTEXT ".len()..].trim()
    } else if upper.starts_with("KEY ") {
        input["KEY ".len()..].trim()
    } else if upper.starts_with("INDEX ") {
        input["INDEX ".len()..].trim()
    } else {
        return None;
    };

    let (name, cols) = parse_alter_table_index_definition(stripped)?;
    Some(CreateTableIndexSpec { name, columns: cols, unique: is_unique, fulltext: is_fulltext })
}

/// Parse a parenthesized column list: `(col1, col2, ...)`.
pub fn parse_parenthesized_column_list(input: &str) -> Option<Vec<String>> {
    let input = input.trim();
    let inner = if input.starts_with('(') && input.ends_with(')') {
        &input[1..input.len()-1]
    } else {
        return None;
    };
    let cols: Vec<String> = split_top_level(inner, ',')
        .into_iter()
        .map(|s| {
            let s = s.trim().to_string();
            let s = if let Some(p) = s.find('(') { s[..p].trim().to_string() } else { s };
            strip_identifier_quotes(&s)
        })
        .filter(|s| !s.is_empty())
        .collect();
    if cols.is_empty() { None } else { Some(cols) }
}

/// Parse `table [[LEFT|INNER] JOIN other ON a.col = b.col]`.
pub fn parse_select_source(input: &str) -> Option<(ObjectName, Option<SelectJoin>)> {
    let input = input.trim();
    let upper = input.to_ascii_uppercase();

    // Find JOIN keyword (LEFT JOIN, LEFT OUTER JOIN, INNER JOIN, JOIN)
    let join_info = {
        if let Some(p) = find_keyword_outside_quotes(&upper, "LEFT OUTER JOIN") {
            Some((SelectJoinType::Left, p, p + "LEFT OUTER JOIN".len()))
        } else if let Some(p) = find_keyword_outside_quotes(&upper, "LEFT JOIN") {
            Some((SelectJoinType::Left, p, p + "LEFT JOIN".len()))
        } else if let Some(p) = find_keyword_outside_quotes(&upper, "INNER JOIN") {
            Some((SelectJoinType::Inner, p, p + "INNER JOIN".len()))
        } else if let Some(p) = find_keyword_outside_quotes(&upper, "JOIN") {
            Some((SelectJoinType::Inner, p, p + "JOIN".len()))
        } else {
            None
        }
    };

    if let Some((join_type, join_start, join_end)) = join_info {
        let table_str = input[..join_start].trim();
        let after_join = input[join_end..].trim();
        let table_name = parse_object_name(strip_table_alias(table_str))?;

        let upper_after = after_join.to_ascii_uppercase();
        let on_pos = find_keyword_outside_quotes(&upper_after, "ON")?;
        let join_table_str = after_join[..on_pos].trim();
        let on_clause = after_join[on_pos + "ON".len()..].trim();

        let join_table = parse_object_name(strip_table_alias(join_table_str))?;
        let eq_pos = find_operator_outside_quotes(on_clause, '=')?;
        let left_part = on_clause[..eq_pos].trim();
        let right_part = on_clause[eq_pos + 1..].trim();

        let left_col = strip_identifier_quotes(left_part);
        let right_col = strip_identifier_quotes(right_part);

        Some((table_name, Some(SelectJoin {
            name: join_table,
            alias: None,
            join_type,
            left_column: left_col,
            right_column: right_col,
        })))
    } else {
        Some((parse_object_name(strip_table_alias(input))?, None))
    }
}

/// Split `[db_name] [LIKE 'pattern']` returning (db_or_empty, like_pattern).
pub fn split_show_like_clause(input: &str) -> Option<(&str, Option<String>)> {
    let input = input.trim();
    let upper = input.to_ascii_uppercase();
    if let Some(like_pos) = find_keyword_outside_quotes(&upper, "LIKE") {
        let before = input[..like_pos].trim();
        let like_val = input[like_pos + "LIKE".len()..].trim();
        let pattern = decode_literal(like_val);
        return Some((before, Some(pattern)));
    }
    Some((input, None))
}

/// Extract WHERE predicates from `... WHERE ...`.
/// Returns `(before_where, primary_predicates, primary_subquery_predicates, or_groups)`.
/// `or_groups` is non-empty when the WHERE clause contains top-level OR.
pub fn split_where_predicates_clause(input: &str) -> Option<(&str, Vec<Predicate>, Vec<SubqueryPredicate>, Vec<(Vec<Predicate>, Vec<SubqueryPredicate>)>)> {
    let upper = input.to_ascii_uppercase();
    if let Some(where_pos) = find_keyword_outside_quotes(&upper, "WHERE") {
        let before = &input[..where_pos];
        let after_where = input[where_pos + "WHERE".len()..].trim_start();
        let or_clauses = split_or_clauses(after_where);
        if or_clauses.len() <= 1 {
            // No top-level OR — parse as before
            let (preds, subquery_preds) = parse_and_predicates_with_subqueries(after_where);
            Some((before.trim(), preds, subquery_preds, vec![]))
        } else {
            // Has OR: parse first group as primary, rest as or_groups
            let mut iter = or_clauses.into_iter();
            let first = iter.next().unwrap();
            let (primary_preds, primary_subquery) = parse_and_predicates_with_subqueries(&first);
            let or_groups: Vec<(Vec<Predicate>, Vec<SubqueryPredicate>)> = iter
                .map(|clause| parse_and_predicates_with_subqueries(&clause))
                .collect();
            Some((before.trim(), primary_preds, primary_subquery, or_groups))
        }
    } else {
        Some((input.trim(), vec![], vec![], vec![]))
    }
}

/// Extract WHERE predicates and optional LIMIT.
pub fn split_where_predicates_limit_clause(input: &str) -> Option<(&str, Vec<Predicate>, Option<usize>)> {
    let (before_limit, limit) = split_limit_clause(input)?;
    let (rest, preds, _subquery_preds, _or_groups) = split_where_predicates_clause(before_limit)?;
    Some((rest, preds, limit))
}

/// Extract ORDER BY clause.
pub fn split_order_by_clause(input: &str) -> Option<(&str, Vec<OrderBy>)> {
    let upper = input.to_ascii_uppercase();
    if let Some(pos) = find_keyword_outside_quotes(&upper, "ORDER BY") {
        let before = &input[..pos];
        let after = input[pos + "ORDER BY".len()..].trim_start();
        let order_bys: Vec<OrderBy> = split_top_level(after, ',')
            .into_iter()
            .filter_map(|s| parse_order_by(&s))
            .collect();
        Some((before.trim(), order_bys))
    } else {
        Some((input.trim(), vec![]))
    }
}

/// Extract GROUP BY clause.
pub fn split_group_by_clause(input: &str) -> Option<(&str, Vec<String>)> {
    let upper = input.to_ascii_uppercase();
    if let Some(pos) = find_keyword_outside_quotes(&upper, "GROUP BY") {
        let before = &input[..pos];
        let after = input[pos + "GROUP BY".len()..].trim_start();
        let groups: Vec<String> = split_top_level(after, ',')
            .into_iter()
            .filter_map(|s| parse_group_by_column(&s))
            .collect();
        Some((before.trim(), groups))
    } else {
        Some((input.trim(), vec![]))
    }
}

/// Extract HAVING clause.
pub fn split_having_clause(input: &str) -> Option<(&str, Vec<Predicate>)> {
    let upper = input.to_ascii_uppercase();
    if let Some(pos) = find_keyword_outside_quotes(&upper, "HAVING") {
        let before = &input[..pos];
        let after = input[pos + "HAVING".len()..].trim_start();
        let preds = parse_and_predicates(after);
        Some((before.trim(), preds))
    } else {
        Some((input.trim(), vec![]))
    }
}

/// Extract LIMIT clause.
pub fn split_limit_clause(input: &str) -> Option<(&str, Option<usize>)> {
    let upper = input.to_ascii_uppercase();
    if let Some(pos) = find_keyword_outside_quotes(&upper, "LIMIT") {
        let before = &input[..pos];
        let after = input[pos + "LIMIT".len()..].trim_start();
        let limit = parse_limit(after.split_whitespace().next().unwrap_or(""));
        Some((before.trim(), limit))
    } else {
        Some((input.trim(), None))
    }
}

/// Parse AND-chained predicates (no OR support).
pub fn parse_and_predicates(input: &str) -> Vec<Predicate> {
    let (preds, _) = parse_and_predicates_with_subqueries(input);
    preds
}

/// Parse AND-chained predicates, separating scalar predicates from subquery predicates.
pub fn parse_and_predicates_with_subqueries(input: &str) -> (Vec<Predicate>, Vec<SubqueryPredicate>) {
    let mut scalar_preds: Vec<Predicate> = Vec::new();
    let mut subquery_preds: Vec<SubqueryPredicate> = Vec::new();

    for part in split_and_clauses_between_aware(input) {
        let part = part.trim();
        let upper = part.to_ascii_uppercase();
        if upper.starts_with("EXISTS") || upper.starts_with("NOT EXISTS") {
            if let Some(sp) = parse_exists_subquery(part) {
                subquery_preds.push(sp);
                continue;
            }
        }
        // Check for `col [NOT] BETWEEN low AND high`
        let (is_not_between, between_kw) = if let Some(_) = find_keyword_outside_quotes(&upper, "NOT BETWEEN") {
            (true, "NOT BETWEEN")
        } else if let Some(_) = find_keyword_outside_quotes(&upper, "BETWEEN") {
            (false, "BETWEEN")
        } else {
            (false, "")
        };
        if !between_kw.is_empty() {
            let b_pos = find_keyword_outside_quotes(&upper, between_kw).unwrap();
            let col = strip_identifier_quotes(part[..b_pos].trim());
            let after = &part[b_pos + between_kw.len()..];
            let after_upper = after.to_ascii_uppercase();
            if let Some(and_pos) = find_keyword_outside_quotes(&after_upper, "AND") {
                let low = decode_identifier_or_literal(after[..and_pos].trim());
                let high = decode_identifier_or_literal(after[and_pos + "AND".len()..].trim());
                if !is_not_between {
                    // col >= low AND col <= high
                    scalar_preds.push(Predicate { column: col.clone(), operator: PredicateOperator::Gte, value: low });
                    scalar_preds.push(Predicate { column: col, operator: PredicateOperator::Lte, value: high });
                }
                // NOT BETWEEN is skipped (unsupported, silently dropped)
                continue;
            }
        }
        // Check for `col [NOT] IN (...)`
        if let Some(sp) = parse_in_predicate(part) {
            subquery_preds.push(sp);
            continue;
        }
        if let Some(pred) = parse_predicate(part) {
            scalar_preds.push(pred);
        }
    }
    (scalar_preds, subquery_preds)
}

/// Parse `EXISTS (SELECT ...)` or `NOT EXISTS (SELECT ...)`.
fn parse_exists_subquery(input: &str) -> Option<SubqueryPredicate> {
    let upper = input.trim().to_ascii_uppercase();
    let (negated, after) = if upper.starts_with("NOT EXISTS") {
        (true, input.trim()["NOT EXISTS".len()..].trim())
    } else if upper.starts_with("EXISTS") {
        (false, input.trim()["EXISTS".len()..].trim())
    } else {
        return None;
    };
    let inner_sql = extract_paren_body(after)?;
    let upper_inner = inner_sql.trim().to_ascii_uppercase();
    if !upper_inner.starts_with("SELECT") {
        return None;
    }
    Some(SubqueryPredicate::Exists {
        negated,
        sql: inner_sql.trim().to_string(),
    })
}

/// Parse `col [NOT] IN (SELECT ...)` or `col [NOT] IN (val1, val2, ...)`.
fn parse_in_predicate(input: &str) -> Option<SubqueryPredicate> {
    let upper = input.trim().to_ascii_uppercase();
    // Find " NOT IN (" or " IN ("
    let (col_part, negated, after_in) = if let Some(pos) = find_keyword_outside_quotes(&upper, "NOT IN") {
        let col = input[..pos].trim().to_string();
        let after = input[pos + "NOT IN".len()..].trim();
        (col, true, after)
    } else if let Some(pos) = find_keyword_outside_quotes(&upper, "IN") {
        let col = input[..pos].trim().to_string();
        let after = input[pos + "IN".len()..].trim();
        (col, false, after)
    } else {
        return None;
    };
    // after_in should start with '('
    if !after_in.trim_start().starts_with('(') {
        return None;
    }
    let inner_sql = extract_paren_body(after_in.trim_start())?;
    let upper_inner = inner_sql.trim().to_ascii_uppercase();
    if upper_inner.starts_with("SELECT") {
        let subquery_inner = crate::parse_minimal(inner_sql);
        if matches!(subquery_inner, crate::ast::MinimalStatement::Unsupported(_)) {
            return None;
        }
        Some(SubqueryPredicate::InSubquery {
            column: col_part,
            negated,
            sql: inner_sql.trim().to_string(),
        })
    } else {
        // Scalar value list: val1, val2, ...
        let values: Vec<String> = split_top_level(inner_sql, ',')
            .into_iter()
            .map(|v| decode_identifier_or_literal(v.trim()))
            .collect();
        if values.is_empty() {
            return None;
        }
        Some(SubqueryPredicate::InList {
            column: col_part,
            negated,
            values,
        })
    }
}

/// Parse `col [NOT] IN (SELECT ...)` — kept for back-compat; delegates to parse_in_predicate.
fn parse_in_subquery(input: &str) -> Option<SubqueryPredicate> {
    parse_in_predicate(input)
}

/// Extract the content between the outermost parentheses of `(...)`.
fn extract_paren_body(input: &str) -> Option<&str> {
    let input = input.trim();
    if !input.starts_with('(') {
        return None;
    }
    let mut depth = 0usize;
    let mut end = 0usize;
    for (i, c) in input.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    end = i;
                    break;
                }
            }
            _ => {}
        }
    }
    if depth != 0 { return None; }
    Some(&input[1..end])
}

/// Parse single assignment `col = value`.
pub fn parse_assignment(input: &str) -> Option<Assignment> {
    let input = input.trim();
    let eq_pos = find_operator_outside_quotes(input, '=')?;
    let column = strip_identifier_quotes(input[..eq_pos].trim());
    let value = decode_identifier_or_literal(input[eq_pos + 1..].trim());
    if column.is_empty() {
        return None;
    }
    Some(Assignment { column, value })
}

/// Parse a single WHERE predicate clause.
pub fn parse_predicate(input: &str) -> Option<Predicate> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let upper = input.to_ascii_uppercase();

    // IS NOT NULL
    if let Some(col) = parse_null_predicate_column(input, "IS NOT NULL") {
        return Some(Predicate {
            column: strip_identifier_quotes(&col),
            operator: PredicateOperator::IsNotNull,
            value: NULL_SENTINEL.to_string(),
        });
    }
    // IS NULL
    if let Some(col) = parse_null_predicate_column(input, "IS NULL") {
        return Some(Predicate {
            column: strip_identifier_quotes(&col),
            operator: PredicateOperator::IsNull,
            value: NULL_SENTINEL.to_string(),
        });
    }
    // NOT LIKE
    if let Some(pos) = find_keyword_outside_quotes(&upper, "NOT LIKE") {
        let col = strip_identifier_quotes(input[..pos].trim());
        let val = decode_identifier_or_literal(input[pos + "NOT LIKE".len()..].trim());
        return Some(Predicate { column: col, operator: PredicateOperator::NotLike, value: val });
    }
    // LIKE
    if let Some(pos) = find_keyword_outside_quotes(&upper, "LIKE") {
        let col = strip_identifier_quotes(input[..pos].trim());
        let val = decode_identifier_or_literal(input[pos + "LIKE".len()..].trim());
        return Some(Predicate { column: col, operator: PredicateOperator::Like, value: val });
    }

    // Two-char comparison operators
    let two_char = &[("<=", PredicateOperator::Lte), (">=", PredicateOperator::Gte), ("<>", PredicateOperator::NotEq), ("!=", PredicateOperator::NotEq)];
    for (op_str, op_enum) in two_char {
        if let Some(pos) = input.find(op_str) {
            let before = &input[..pos];
            if before.chars().filter(|&c| c == '\'').count() % 2 == 0 {
                let col = strip_identifier_quotes(before.trim());
                let val = decode_identifier_or_literal(input[pos + op_str.len()..].trim());
                if !col.is_empty() {
                    return Some(Predicate { column: col, operator: *op_enum, value: val });
                }
            }
        }
    }

    // Single-char operators
    for (op_char, op_enum) in &[('=', PredicateOperator::Eq), ('<', PredicateOperator::Lt), ('>', PredicateOperator::Gt)] {
        if let Some(pos) = find_operator_outside_quotes(input, *op_char) {
            let col = strip_identifier_quotes(input[..pos].trim());
            let val = decode_identifier_or_literal(input[pos + 1..].trim());
            if !col.is_empty() {
                return Some(Predicate { column: col, operator: *op_enum, value: val });
            }
        }
    }

    None
}

/// Parse `col IS NULL` or `col IS NOT NULL`, returning the column part.
pub fn parse_null_predicate_column(input: &str, keyword: &str) -> Option<String> {
    let upper = input.to_ascii_uppercase();
    if let Some(pos) = find_keyword_outside_quotes(&upper, keyword) {
        let col_part = input[..pos].trim();
        if !col_part.is_empty() {
            return Some(col_part.to_string());
        }
    }
    None
}

/// Parse `col [ASC|DESC]` into OrderBy.
pub fn parse_order_by(input: &str) -> Option<OrderBy> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let upper = input.to_ascii_uppercase();
    let (col_part, descending) = if upper.ends_with(" DESC") {
        (&input[..input.len() - " DESC".len()], true)
    } else if upper.ends_with(" ASC") {
        (&input[..input.len() - " ASC".len()], false)
    } else {
        (input, false)
    };
    let column = strip_identifier_quotes(col_part.trim());
    if column.is_empty() { None } else { Some(OrderBy { column, descending }) }
}

/// Parse LIMIT value.
pub fn parse_limit(input: &str) -> Option<usize> {
    input.trim().split_whitespace().next()?.parse::<usize>().ok()
}

/// Parse SELECT column list (between SELECT and FROM).
pub fn parse_select_columns(input: &str) -> Option<(Vec<SelectProjection>, Vec<SelectAggregateItem>)> {
    let input = input.trim();
    if input == "*" {
        return Some((vec![], vec![]));
    }
    let items = split_top_level(input, ',');
    let mut projections = Vec::new();
    let mut aggregates = Vec::new();
    let mut pos = 0usize;

    for item in &items {
        let item = item.trim();
        if item.is_empty() { continue; }
        let (expr_part, alias) = split_select_item_alias(item)?;
        let alias = alias.map(ToString::to_string);
        if let Some(agg) = parse_select_aggregate(expr_part) {
            aggregates.push(SelectAggregateItem { position: pos, aggregate: agg, alias });
        } else if let Some(expr) = parse_select_expr(expr_part) {
            // Expression column (CASE, function, arithmetic)
            let display_name = alias.clone().unwrap_or_else(|| expr_part.trim().to_string());
            projections.push(SelectProjection { position: pos, name: display_name, alias, expr: Some(expr) });
        } else {
            let trimmed = expr_part.trim();
            let upper_trimmed = trimmed.to_ascii_uppercase();
            // Detect literals (numbers, strings, NULL) so they are treated as
            // expressions rather than column names.
            if upper_trimmed == "NULL" {
                let display_name = alias.clone().unwrap_or_else(|| "NULL".to_string());
                projections.push(SelectProjection { position: pos, name: display_name, alias, expr: Some(Expr::Null) });
            } else if trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2 {
                let inner = trimmed[1..trimmed.len()-1].to_string();
                let display_name = alias.clone().unwrap_or_else(|| trimmed.to_string());
                projections.push(SelectProjection { position: pos, name: display_name, alias, expr: Some(Expr::Literal(inner)) });
            } else if trimmed.parse::<f64>().is_ok() {
                let display_name = alias.clone().unwrap_or_else(|| trimmed.to_string());
                projections.push(SelectProjection { position: pos, name: display_name, alias, expr: Some(Expr::Literal(trimmed.to_string())) });
            } else {
                let name = strip_identifier_quotes(trimmed);
                projections.push(SelectProjection { position: pos, name, alias, expr: None });
            }
        }
        pos += 1;
    }
    Some((projections, aggregates))
}

/// Parse an aggregate expression like `COUNT(*)`, `MIN(col)`, etc.
pub fn parse_select_aggregate(input: &str) -> Option<SelectAggregate> {
    let upper = input.trim().to_ascii_uppercase();
    if upper == "COUNT(*)" {
        return Some(SelectAggregate::CountAll);
    }
    if let Some(col) = parse_named_aggregate_function(input.trim(), "COUNT") {
        return Some(SelectAggregate::CountColumn(col));
    }
    if let Some(col) = parse_named_aggregate_function(input.trim(), "MIN") {
        return Some(SelectAggregate::Min(col));
    }
    if let Some(col) = parse_named_aggregate_function(input.trim(), "MAX") {
        return Some(SelectAggregate::Max(col));
    }
    if let Some(col) = parse_named_aggregate_function(input.trim(), "SUM") {
        return Some(SelectAggregate::Sum(col));
    }
    if let Some(col) = parse_named_aggregate_function(input.trim(), "AVG") {
        return Some(SelectAggregate::Avg(col));
    }
    None
}

/// Parse `FUNC(col)` for aggregate function, returning the column name.
pub fn parse_named_aggregate_function(input: &str, func_name: &str) -> Option<String> {
    let prefix = format!("{}(", func_name.to_ascii_uppercase());
    let upper = input.trim().to_ascii_uppercase();
    if upper.starts_with(&prefix) && upper.ends_with(')') {
        let inner = &input[prefix.len()..input.trim_end_matches(')').len() + 1 - 1];
        // Actually: strip the outer ) properly
        let end = input.rfind(')')?;
        let inner = &input[prefix.len()..end];
        let col = strip_identifier_quotes(inner.trim());
        if !col.is_empty() && col.to_ascii_uppercase() != "SELECT" {
            return Some(col);
        }
    }
    None
}

/// Split `expr [AS alias]` returning (expr, optional alias).
pub fn split_select_item_alias(input: &str) -> Option<(&str, Option<&str>)> {
    let upper = input.trim().to_ascii_uppercase();
    if let Some(pos) = find_keyword_outside_quotes(&upper, "AS") {
        let expr = input[..pos].trim();
        let alias_raw = input[pos + "AS".len()..].trim();
        let alias = if alias_raw.is_empty() {
            None
        } else {
            Some(input[input.len() - alias_raw.len()..].trim())
        };
        return Some((expr, alias));
    }
    Some((input.trim(), None))
}

/// Parse a GROUP BY column.
pub fn parse_group_by_column(input: &str) -> Option<String> {
    let s = strip_identifier_quotes(input.trim());
    if s.is_empty() { None } else { Some(s) }
}

/// Parse privilege scope: `db.*`, `db.table`, `*.*` -> (database, table).
pub fn parse_privilege_scope(scope: &str) -> (Option<String>, Option<String>) {
    let scope = scope.trim();
    if scope == "*.*" {
        return (None, None);
    }
    let parts: Vec<&str> = scope.splitn(2, '.').collect();
    if parts.len() == 2 {
        let db = parts[0].trim();
        let tbl = parts[1].trim();
        let db = if db == "*" { None } else { Some(strip_identifier_quotes(db)) };
        let tbl = if tbl == "*" { None } else { Some(strip_identifier_quotes(tbl)) };
        (db, tbl)
    } else {
        (Some(strip_identifier_quotes(scope)), None)
    }
}
// No cross-module deps needed; uses only ast types
#[allow(unused_imports)]
use super::ast::*;

// ---------------------------------------------------------------------------
// Multi-JOIN source parsing
// ---------------------------------------------------------------------------

/// Find the next JOIN keyword (LEFT JOIN, INNER JOIN, JOIN, etc.) starting at `start` in `upper`.
fn find_next_join_keyword(upper: &str, start: usize) -> Option<(SelectJoinType, usize, usize)> {
    let slice = &upper[start..];
    // Must find the *earliest* join keyword
    let mut best: Option<(SelectJoinType, usize, usize)> = None;
    for (jtype, kw) in [
        (SelectJoinType::Left, "LEFT OUTER JOIN"),
        (SelectJoinType::Left, "LEFT JOIN"),
        (SelectJoinType::Inner, "INNER JOIN"),
        (SelectJoinType::Inner, "RIGHT OUTER JOIN"),
        (SelectJoinType::Inner, "RIGHT JOIN"),
        (SelectJoinType::Inner, "CROSS JOIN"),
        (SelectJoinType::Inner, "JOIN"),
    ] {
        if let Some(pos) = find_keyword_outside_quotes(slice, kw) {
            let abs_start = start + pos;
            let abs_end = abs_start + kw.len();
            if best.as_ref().is_none_or(|(_, bp, _)| abs_start < *bp) {
                best = Some((jtype, abs_start, abs_end));
            }
        }
    }
    best
}

/// Parse multi-table source: `t1 JOIN t2 ON ... JOIN t3 ON ...`
pub fn parse_select_source_multi(input: &str) -> Option<(ObjectName, Option<String>, Vec<SelectJoin>)> {
    let input = input.trim();
    let upper = input.to_ascii_uppercase();
    let mut joins = Vec::new();

    let first_join = find_next_join_keyword(&upper, 0);
    if first_join.is_none() {
        // No join at all
        let base_alias = get_table_alias(input);
        return Some((parse_object_name(strip_table_alias(input))?, base_alias, vec![]));
    }

    let (_, first_join_start, _) = first_join.unwrap();
    let table_str = input[..first_join_start].trim();
    let base_alias = get_table_alias(table_str);
    let base_table = parse_object_name(strip_table_alias(table_str))?;

    let mut search_start = first_join_start;
    while let Some((join_type, j_start, j_end)) = find_next_join_keyword(&upper, search_start) {
        if j_start != search_start {
            break; // Something unexpected
        }
        let remaining = &input[j_end..];
        let remaining_upper = remaining.to_ascii_uppercase().to_string();
        // Find ON keyword
        let on_pos = find_keyword_outside_quotes(&remaining_upper, "ON")?;
        let join_table_str = remaining[..on_pos].trim();
        let after_on_raw = &remaining[on_pos + "ON".len()..];
        let after_on_trim_offset = after_on_raw.len() - after_on_raw.trim_start().len();
        let after_on = after_on_raw.trim();
        let after_on_upper = after_on.to_ascii_uppercase();
        // Absolute offset of `after_on[0]` in `input`
        let after_on_abs = j_end + on_pos + "ON".len() + after_on_trim_offset;

        // The ON clause ends at the next JOIN keyword (or end of string)
        let next_join_in_after = find_next_join_keyword(&after_on_upper, 0);
        let (on_clause, next_search_offset) = if let Some((_, nj_start, _)) = next_join_in_after {
            (&after_on[..nj_start], after_on_abs + nj_start)
        } else {
            (after_on, input.len())
        };
        let on_clause = on_clause.trim();

        let join_alias = get_table_alias(join_table_str);
        let join_table = parse_object_name(strip_table_alias(join_table_str))?;
        let eq_pos = find_operator_outside_quotes(on_clause, '=')?;
        let left_part = on_clause[..eq_pos].trim();
        let right_part = on_clause[eq_pos + 1..].trim();

        let left_col = strip_identifier_quotes(left_part);
        let right_col = strip_identifier_quotes(right_part);

        joins.push(SelectJoin {
            name: join_table,
            alias: join_alias,
            join_type,
            left_column: left_col,
            right_column: right_col,
        });

        search_start = next_search_offset;
        if search_start >= input.len() {
            break;
        }
    }

    Some((base_table, base_alias, joins))
}

// ---------------------------------------------------------------------------
// Expression parsing (for SELECT list: CASE, functions, arithmetic)
// ---------------------------------------------------------------------------

/// Try to parse a SELECT item as an expression. Returns Some(Expr) if it looks
/// like CASE, a known function call, or arithmetic.
pub fn parse_select_expr(input: &str) -> Option<Expr> {
    let trimmed = input.trim();
    let upper = trimmed.to_ascii_uppercase();

    // CASE expression
    if upper.starts_with("CASE ") || upper.starts_with("CASE\n") || upper.starts_with("CASE\r") {
        return parse_case_expr(trimmed);
    }

    // Function call: NAME(...)
    if let Some(expr) = parse_function_call_expr(trimmed) {
        return Some(expr);
    }

    // Arithmetic: contains +, -, *, / outside quotes at top level
    if has_top_level_arithmetic(trimmed) {
        return parse_arithmetic_expr(trimmed);
    }

    None
}

fn parse_case_expr(input: &str) -> Option<Expr> {
    let upper = input.to_ascii_uppercase();
    // Remove leading CASE and trailing END
    let end_pos = upper.rfind("END")?;
    let body = input["CASE".len()..end_pos].trim();
    let body_upper = body.to_ascii_uppercase();

    let mut when_clauses = Vec::new();
    let mut else_clause = None;

    // Split into WHEN ... THEN ... segments and optional ELSE
    let mut rest = body;
    let mut rest_upper = body_upper.as_str();

    while let Some(when_pos) = find_keyword_outside_quotes(rest_upper, "WHEN") {
        rest = rest[when_pos + "WHEN".len()..].trim();
        rest_upper = &rest_upper[when_pos + "WHEN".len()..].trim_start();
        let then_pos = find_keyword_outside_quotes(rest_upper, "THEN")?;
        let cond_str = rest[..then_pos].trim();
        rest = rest[then_pos + "THEN".len()..].trim();
        rest_upper = &rest_upper[then_pos + "THEN".len()..].trim_start();

        // The value extends until the next WHEN, ELSE, or end of body
        let value_end = find_keyword_outside_quotes(rest_upper, "WHEN")
            .or_else(|| find_keyword_outside_quotes(rest_upper, "ELSE"))
            .unwrap_or(rest.len());
        let val_str = rest[..value_end].trim();

        let cond = parse_condition_expr(cond_str)?;
        let val = parse_value_expr(val_str)?;
        when_clauses.push((Box::new(cond), Box::new(val)));

        rest = &rest[value_end..];
        rest_upper = &rest_upper[value_end..];
    }

    // Check for ELSE
    if let Some(else_pos) = find_keyword_outside_quotes(rest_upper, "ELSE") {
        let else_val_str = rest[else_pos + "ELSE".len()..].trim();
        if !else_val_str.is_empty() {
            else_clause = Some(Box::new(parse_value_expr(else_val_str)?));
        }
    }

    if when_clauses.is_empty() {
        return None;
    }

    Some(Expr::Case { when_clauses, else_clause })
}

fn parse_condition_expr(input: &str) -> Option<Expr> {
    let input = input.trim();
    let upper = input.to_ascii_uppercase();

    // IS NOT NULL / IS NULL
    if let Some(pos) = find_keyword_outside_quotes(&upper, "IS NOT NULL") {
        let col = input[..pos].trim();
        return Some(Expr::IsNull {
            expr: Box::new(parse_value_expr(col)?),
            negated: true,
        });
    }
    if let Some(pos) = find_keyword_outside_quotes(&upper, "IS NULL") {
        let col = input[..pos].trim();
        return Some(Expr::IsNull {
            expr: Box::new(parse_value_expr(col)?),
            negated: false,
        });
    }

    // AND / OR (simple top-level)
    if let Some(pos) = find_keyword_outside_quotes(&upper, "AND") {
        let left = parse_condition_expr(input[..pos].trim())?;
        let right = parse_condition_expr(input[pos + "AND".len()..].trim())?;
        return Some(Expr::BoolOp { left: Box::new(left), op: BoolOperator::And, right: Box::new(right) });
    }
    if let Some(pos) = find_keyword_outside_quotes(&upper, "OR") {
        let left = parse_condition_expr(input[..pos].trim())?;
        let right = parse_condition_expr(input[pos + "OR".len()..].trim())?;
        return Some(Expr::BoolOp { left: Box::new(left), op: BoolOperator::Or, right: Box::new(right) });
    }

    // Comparison operators
    if let Some((op, start, end)) = find_comparison_operator_outside_quotes(input) {
        let left = input[..start].trim();
        let right = input[end..].trim();
        let cmp_op = op;
        return Some(Expr::Compare {
            left: Box::new(parse_value_expr(left)?),
            op: cmp_op,
            right: Box::new(parse_value_expr(right)?),
        });
    }

    // Fallback: treat as a value expression (truthy)
    parse_value_expr(input)
}

/// Parse a value expression (column, literal, function call, arithmetic).
pub fn parse_value_expr(input: &str) -> Option<Expr> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let upper = trimmed.to_ascii_uppercase();

    // NULL literal
    if upper == "NULL" {
        return Some(Expr::Null);
    }

    // Parenthesized expression
    if trimmed.starts_with('(') && trimmed.ends_with(')') {
        let inner = &trimmed[1..trimmed.len() - 1];
        return parse_value_expr(inner);
    }

    // Function call
    if let Some(expr) = parse_function_call_expr(trimmed) {
        return Some(expr);
    }

    // Arithmetic (check before literal/column since `1+1` should be arithmetic)
    if has_top_level_arithmetic(trimmed) {
        if let Some(expr) = parse_arithmetic_expr(trimmed) {
            return Some(expr);
        }
    }

    // String literal
    if (trimmed.starts_with('\'') && trimmed.ends_with('\''))
        || (trimmed.starts_with('"') && trimmed.ends_with('"'))
    {
        return Some(Expr::Literal(strip_quotes(trimmed)));
    }

    // Numeric literal
    if trimmed.parse::<f64>().is_ok() || upper == "TRUE" || upper == "FALSE" {
        return Some(Expr::Literal(trimmed.to_string()));
    }

    // Unary minus
    if trimmed.starts_with('-') {
        if let Some(inner) = parse_value_expr(&trimmed[1..]) {
            return Some(Expr::Negate(Box::new(inner)));
        }
    }

    // INTERVAL expression: INTERVAL <value> <unit>
    if upper.starts_with("INTERVAL ") {
        let rest = trimmed["INTERVAL ".len()..].trim();
        // Split into value and unit, e.g. "7 DAY", "1 MONTH"
        if let Some(space_pos) = rest.rfind(|c: char| c.is_whitespace()) {
            let val_part = rest[..space_pos].trim();
            let unit_part = rest[space_pos..].trim().to_ascii_uppercase();
            if let Some(val_expr) = parse_value_expr(val_part) {
                return Some(Expr::Function {
                    name: "INTERVAL".to_string(),
                    args: vec![val_expr, Expr::Literal(unit_part)],
                });
            }
        }
    }

    // Column reference (identifier)
    let name = strip_identifier_quotes(trimmed);
    if !name.is_empty() {
        return Some(Expr::Column(name));
    }

    None
}

fn parse_function_call_expr(input: &str) -> Option<Expr> {
    let trimmed = input.trim();
    // Pattern: IDENT( ... )
    let open = trimmed.find('(')?;
    let name_part = trimmed[..open].trim();
    if name_part.is_empty() || !name_part.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    if !trimmed.ends_with(')') {
        return None;
    }
    let inner = &trimmed[open + 1..trimmed.len() - 1];
    let func_name = name_part.to_ascii_uppercase();

    // Skip known aggregate functions — they are handled separately
    if matches!(func_name.as_str(), "COUNT" | "MIN" | "MAX" | "SUM" | "AVG") {
        return None;
    }

    let args = if inner.trim().is_empty() {
        vec![]
    } else {
        split_top_level(inner, ',')
            .into_iter()
            .filter_map(|a| {
                let a = a.trim();
                // Try condition expression first (handles comparisons like `val = 0`),
                // then fall back to value expression.
                parse_condition_expr(a).or_else(|| parse_value_expr(a))
            })
            .collect()
    };

    Some(Expr::Function { name: func_name, args })
}

fn has_top_level_arithmetic(input: &str) -> bool {
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    let mut depth: i32 = 0;
    while i < n {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            i += 1;
            while i < n {
                if bytes[i] == b'\\' { i += 2; continue; }
                if bytes[i] == b { i += 1; break; }
                i += 1;
            }
            continue;
        }
        if b == b'(' { depth += 1; }
        else if b == b')' { depth -= 1; }
        else if depth == 0 && (b == b'+' || b == b'*' || b == b'/' || b == b'%') {
            if i > 0 {
                return true;
            }
        } else if depth == 0 && b == b'-' && i > 0 {
            // Check that previous non-space char is not an operator or open-paren
            let prev = input[..i].trim_end().as_bytes().last().copied().unwrap_or(b' ');
            if prev != b'(' && prev != b',' && prev != b'+' && prev != b'-' && prev != b'*' && prev != b'/' {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn parse_arithmetic_expr(input: &str) -> Option<Expr> {
    let trimmed = input.trim();
    // Find the lowest-precedence operator at top level: + or -
    // Then * / %
    if let Some((pos, op)) = find_lowest_precedence_op(trimmed) {
        let left = parse_value_expr(&trimmed[..pos])?;
        let right = parse_value_expr(&trimmed[pos + 1..])?;
        return Some(Expr::BinaryOp { left: Box::new(left), op, right: Box::new(right) });
    }
    None
}

fn find_lowest_precedence_op(input: &str) -> Option<(usize, BinaryOperator)> {
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut depth: i32 = 0;
    let mut best_add_sub: Option<(usize, BinaryOperator)> = None;
    let mut best_mul_div: Option<(usize, BinaryOperator)> = None;
    let mut i = 0;
    while i < n {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            i += 1;
            while i < n {
                if bytes[i] == b'\\' { i += 2; continue; }
                if bytes[i] == b { i += 1; break; }
                i += 1;
            }
            continue;
        }
        if b == b'(' { depth += 1; i += 1; continue; }
        if b == b')' { depth -= 1; i += 1; continue; }
        if depth == 0 && i > 0 {
            match b {
                b'+' => { best_add_sub = Some((i, BinaryOperator::Add)); }
                b'-' => {
                    let prev = input[..i].trim_end().as_bytes().last().copied().unwrap_or(b' ');
                    if prev != b'(' && prev != b',' && prev != b'+' && prev != b'-' && prev != b'*' && prev != b'/' {
                        best_add_sub = Some((i, BinaryOperator::Sub));
                    }
                }
                b'*' => { best_mul_div = Some((i, BinaryOperator::Mul)); }
                b'/' => { best_mul_div = Some((i, BinaryOperator::Div)); }
                b'%' => { best_mul_div = Some((i, BinaryOperator::Mod)); }
                _ => {}
            }
        }
        i += 1;
    }
    // Return lowest precedence first (add/sub), then mul/div
    best_add_sub.or(best_mul_div)
}
