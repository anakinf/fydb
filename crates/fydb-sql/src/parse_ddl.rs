#[allow(unused_imports)]
use super::ast::*;
#[allow(unused_imports)]
use super::parse_util::*;

pub fn parse_create_table_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["CREATE", "TABLE"]) {
        return None;
    }
    let rest = sql["CREATE TABLE".len()..].trim();
    let upper_rest = rest.to_ascii_uppercase();
    let (if_not_exists, rest) = if starts_with_words(rest, &["IF", "NOT", "EXISTS"]) {
        (true, rest["IF NOT EXISTS".len()..].trim())
    } else {
        (false, rest)
    };

    // Handle CREATE TABLE LIKE
    if let Some(like_idx) = find_keyword_outside_quotes(&rest.to_ascii_uppercase(), "LIKE") {
        let name = parse_object_name(rest[..like_idx].trim())?;
        let source = parse_object_name(rest[like_idx + "LIKE".len()..].trim())?;
        return Some(MinimalStatement::CreateTableLike { name, if_not_exists, source });
    }

    let open = rest.find('(')?;
    // Find matching close paren for the column section (handles nested parens)
    let close = {
        let mut depth = 0i32;
        let mut found = None;
        for (i, ch) in rest[open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        found = Some(open + i);
                        break;
                    }
                }
                '\'' => {
                    // skip string literal
                    // This is simplified; fine for DDL column sections
                }
                _ => {}
            }
        }
        found
    }?;
    if close <= open {
        return None;
    }
    let table_name_str = rest[..open].trim();
    if table_name_str.is_empty() {
        return None;
    }
    let object_name = parse_object_name(table_name_str)?;
    let column_section = &rest[open + 1..close];
    let column_defs = split_top_level(column_section, ',');

    let mut columns = Vec::new();
    let mut primary_key_columns = Vec::new();
    let mut indexes = Vec::new();

    for col_def in column_defs {
        let col_def = col_def.trim();
        if col_def.is_empty() {
            continue;
        }
        let upper_def = col_def.to_ascii_uppercase();
        if upper_def.starts_with("PRIMARY KEY") {
            if primary_key_columns.is_empty() {
                if let Some(cols) = parse_parenthesized_column_list(col_def[" PRIMARY KEY".len()..].trim()) {
                    primary_key_columns = cols;
                } else if let Some(cols) = parse_parenthesized_column_list(col_def["PRIMARY KEY".len()..].trim()) {
                    primary_key_columns = cols;
                } else {
                    return None;
                }
                continue;
            }
        }
        // Try unique index
        if let Some(idx) = parse_create_table_index_constraint(col_def, true) {
            indexes.push(idx);
            continue;
        }
        // Try plain index
        if let Some(idx) = parse_create_table_index_constraint(col_def, false) {
            indexes.push(idx);
            continue;
        }
        if upper_def.starts_with("CONSTRAINT ")
            || upper_def.starts_with("FOREIGN KEY")
            || upper_def.contains(" REFERENCES ")
            || upper_def.contains(" CHECK ")
        {
            return None;
        }
        // Must be a column
        if let Some(col) = parse_column_spec(col_def) {
            if upper_def.contains(" REFERENCES ") || upper_def.contains(" CHECK ") {
                return None;
            }
            columns.push(col);
        } else {
            return None;
        }
    }

    let tail = rest[close + 1..].trim();
    let partition = parse_partition_by_clause(tail);
    if tail.to_ascii_uppercase().contains("PARTITION BY") && partition.is_none() {
        return None;
    }

    Some(MinimalStatement::CreateTable {
        name: object_name,
        if_not_exists,
        columns,
        primary_key_columns,
        indexes,
        partition,
    })
}

pub fn parse_create_index_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["CREATE"]) {
        return None;
    }
    let rest = sql["CREATE".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    // Accept FULLTEXT INDEX / FULLTEXT KEY (treated as a non-unique index)
    let (unique, rest) = if upper.starts_with("UNIQUE INDEX ") || upper.starts_with("UNIQUE KEY ") {
        let skip = if upper.starts_with("UNIQUE INDEX ") { "UNIQUE INDEX ".len() } else { "UNIQUE KEY ".len() };
        (true, rest[skip..].trim())
    } else if upper.starts_with("FULLTEXT INDEX ") || upper.starts_with("FULLTEXT KEY ") {
        let skip = if upper.starts_with("FULLTEXT INDEX ") { "FULLTEXT INDEX ".len() } else { "FULLTEXT KEY ".len() };
        (false, rest[skip..].trim())
    } else if upper.starts_with("INDEX ") {
        (false, rest["INDEX ".len()..].trim())
    } else {
        return None;
    };

    // name IF NOT EXISTS table (cols)
    let upper2 = rest.to_ascii_uppercase();
    let (if_not_exists, rest) = if starts_with_words(rest, &["IF", "NOT", "EXISTS"]) {
        (true, rest["IF NOT EXISTS".len()..].trim())
    } else {
        (false, rest)
    };

    let on_pos = find_keyword_outside_quotes(&rest.to_ascii_uppercase(), "ON")?;
    let index_name = strip_identifier_quotes(rest[..on_pos].trim());
    let after_on = rest[on_pos + "ON".len()..].trim();
    let open = after_on.find('(')?;
    let table_str = after_on[..open].trim();
    let table = parse_object_name(table_str)?;
    let cols_section = &after_on[open..];
    let columns = parse_parenthesized_column_list(cols_section)?;

    Some(MinimalStatement::CreateIndex {
        name: index_name,
        table,
        columns,
        unique,
        if_not_exists,
    })
}

pub fn parse_create_user_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["CREATE", "USER"]) {
        return None;
    }
    let rest = sql["CREATE USER".len()..].trim();
    let (if_not_exists, rest) = if starts_with_words(rest, &["IF", "NOT", "EXISTS"]) {
        (true, rest["IF NOT EXISTS".len()..].trim())
    } else {
        (false, rest)
    };

    let upper = rest.to_ascii_uppercase();
    // Parse: username IDENTIFIED BY 'password' [SUPERUSER]
    let (username_part, password_part) = if let Some(pos) = find_keyword_outside_quotes(&upper, "IDENTIFIED BY") {
        let u = rest[..pos].trim();
        let p = rest[pos + "IDENTIFIED BY".len()..].trim();
        (u, p)
    } else if let Some(pos) = find_keyword_outside_quotes(&upper, "IDENTIFIED WITH") {
        // IDENTIFIED WITH ... BY password
        let p = rest[pos + "IDENTIFIED WITH".len()..].trim();
        let by_pos = p.to_ascii_uppercase().find("BY ").map(|x| x + 3);
        let pw = if let Some(bp) = by_pos {
            p[bp..].trim()
        } else {
            ""
        };
        (rest[..pos].trim(), pw)
    } else {
        (rest, "")
    };

    // Strip SUPERUSER keyword and handle user@host format
    let username_part = username_part.trim_end_matches(|c: char| c.is_whitespace());
    let username_upper = username_part.to_ascii_uppercase();
    let username_part = if username_upper.ends_with(" SUPERUSER") {
        &username_part[..username_part.len() - " SUPERUSER".len()]
    } else {
        username_part
    };
    let username = strip_identifier_quotes(username_part).trim().to_string();
    let username = username.split('@').next().unwrap_or(&username).trim().to_string();
    let username = strip_identifier_quotes(&username);
    if username.is_empty() {
        return None;
    }

    let superuser = upper.contains("SUPERUSER");
    let password = decode_identifier_or_literal(password_part.trim_end_matches(" SUPERUSER").trim());

    Some(MinimalStatement::CreateUser {
        username,
        password,
        superuser,
        if_not_exists,
    })
}

pub fn parse_alter_user_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["ALTER", "USER"]) {
        return None;
    }
    let rest = sql["ALTER USER".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    let (if_exists, rest) = if starts_with_words(rest, &["IF", "EXISTS"]) {
        (true, rest["IF EXISTS".len()..].trim())
    } else {
        (false, rest)
    };

    let upper2 = rest.to_ascii_uppercase();
    let (username_part, password_part) = if let Some(pos) = find_keyword_outside_quotes(&upper2, "IDENTIFIED BY") {
        let u = rest[..pos].trim();
        let p = rest[pos + "IDENTIFIED BY".len()..].trim();
        (u, p)
    } else {
        (rest, "")
    };

    let username = strip_identifier_quotes(username_part.trim().split('@').next().unwrap_or(username_part));
    if username.is_empty() {
        return None;
    }
    let password = decode_identifier_or_literal(password_part.trim());

    Some(MinimalStatement::AlterUser {
        username,
        password,
        if_exists,
    })
}

pub fn parse_alter_table_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["ALTER", "TABLE"]) {
        return None;
    }
    let rest = sql["ALTER TABLE".len()..].trim();
    let upper = rest.to_ascii_uppercase();

    // Find table name — it ends at the first action keyword
    let action_keywords = [
        "ADD COLUMN ", "ADD PRIMARY KEY", "ADD UNIQUE KEY ", "ADD UNIQUE INDEX ",
        "ADD KEY ", "ADD INDEX ", "ADD ", "MODIFY COLUMN ", "MODIFY ",
        "CHANGE COLUMN ", "CHANGE ", "DROP PRIMARY KEY", "DROP COLUMN ",
        "DROP INDEX ", "DROP KEY ", "DROP ", "RENAME COLUMN ", "RENAME TO ",
        "RENAME ", "ALTER COLUMN ", "ALTER ", "COMMENT ",
        // Table-level options (silently accepted)
        "ENGINE", "DEFAULT CHARACTER SET", "CHARACTER SET", "DEFAULT CHARSET",
        "CHARSET", "DEFAULT COLLATE", "COLLATE", "ROW_FORMAT", "CONVERT ",
    ];
    let mut action_start = None;
    let mut action_kw = "";
    for kw in &action_keywords {
        if let Some(pos) = find_keyword_outside_quotes(&upper, kw.trim()) {
            if action_start.is_none() || pos < action_start.unwrap() {
                action_start = Some(pos);
                action_kw = kw;
            }
        }
    }
    let action_start = action_start?;
    let table_str = rest[..action_start].trim();
    let name = parse_object_name(table_str)?;
    let action_body = rest[action_start..].trim();
    let upper_action = action_body.to_ascii_uppercase();

    let action = parse_alter_table_action(&upper_action, action_body)?;

    Some(MinimalStatement::AlterTable { name, action })
}

fn parse_alter_table_action(upper: &str, original: &str) -> Option<AlterTableAction> {
    // ADD COLUMN
    if upper.starts_with("ADD COLUMN ") || (upper.starts_with("ADD ") && !upper.starts_with("ADD PRIMARY") && !upper.starts_with("ADD KEY") && !upper.starts_with("ADD INDEX") && !upper.starts_with("ADD UNIQUE") && !upper.starts_with("ADD FULLTEXT")) {
        let rest = if upper.starts_with("ADD COLUMN ") {
            &original["ADD COLUMN ".len()..]
        } else {
            &original["ADD ".len()..]
        };
        let position = parse_column_position(rest.trim());
        let mut col = parse_column_spec(rest.trim())?;
        let default_value = col.default_value.take();
        return Some(AlterTableAction::AddColumn { column: col, default_value, position });
    }
    // ADD PRIMARY KEY
    if upper.starts_with("ADD PRIMARY KEY") {
        let rest = original["ADD PRIMARY KEY".len()..].trim();
        let cols = parse_parenthesized_column_list(rest)?;
        return Some(AlterTableAction::AddPrimaryKey { columns: cols });
    }
    // ADD UNIQUE KEY/INDEX
    if upper.starts_with("ADD UNIQUE KEY ") || upper.starts_with("ADD UNIQUE INDEX ") || upper.starts_with("ADD UNIQUE (") {
        let rest = if upper.starts_with("ADD UNIQUE KEY ") {
            original["ADD UNIQUE KEY ".len()..].trim()
        } else if upper.starts_with("ADD UNIQUE INDEX ") {
            original["ADD UNIQUE INDEX ".len()..].trim()
        } else {
            original["ADD UNIQUE ".len()..].trim()
        };
        let (name, cols) = parse_alter_table_index_definition(rest)?;
        return Some(AlterTableAction::AddIndex { name, columns: cols, unique: true });
    }
    // ADD FULLTEXT INDEX/KEY — treated as a non-unique index (FULLTEXT-specific options ignored)
    if upper.starts_with("ADD FULLTEXT INDEX ")
        || upper.starts_with("ADD FULLTEXT KEY ")
        || upper.starts_with("ADD FULLTEXT (")
    {
        let rest = if upper.starts_with("ADD FULLTEXT INDEX ") {
            original["ADD FULLTEXT INDEX ".len()..].trim()
        } else if upper.starts_with("ADD FULLTEXT KEY ") {
            original["ADD FULLTEXT KEY ".len()..].trim()
        } else {
            original["ADD FULLTEXT ".len()..].trim()
        };
        // Strip trailing USING BTREE/HASH index hints (e.g. "idx (col) USING BTREE")
        // by finding the column list end ')' and trimming anything after it.
        let rest = if let Some(close) = rest.rfind(')') {
            &rest[..=close]
        } else {
            rest
        };
        let (name, cols) = parse_alter_table_index_definition(rest)?;
        return Some(AlterTableAction::AddIndex { name, columns: cols, unique: false });
    }
    // ADD KEY/INDEX
    if upper.starts_with("ADD KEY ") || upper.starts_with("ADD INDEX ") {
        let rest = if upper.starts_with("ADD KEY ") {
            original["ADD KEY ".len()..].trim()
        } else {
            original["ADD INDEX ".len()..].trim()
        };
        let (name, cols) = parse_alter_table_index_definition(rest)?;
        return Some(AlterTableAction::AddIndex { name, columns: cols, unique: false });
    }
    // MODIFY COLUMN
    if upper.starts_with("MODIFY COLUMN ") || upper.starts_with("MODIFY ") {
        let rest = if upper.starts_with("MODIFY COLUMN ") {
            &original["MODIFY COLUMN ".len()..]
        } else {
            &original["MODIFY ".len()..]
        };
        let position = parse_column_position(rest.trim());
        let col = parse_column_spec(rest.trim())?;
        return Some(AlterTableAction::ModifyColumn { column: col, position });
    }
    // CHANGE COLUMN / CHANGE
    if upper.starts_with("CHANGE COLUMN ") || upper.starts_with("CHANGE ") {
        let rest = if upper.starts_with("CHANGE COLUMN ") {
            original["CHANGE COLUMN ".len()..].trim()
        } else {
            original["CHANGE ".len()..].trim()
        };
        // First token = old name
        let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
        let old_name = strip_identifier_quotes(rest[..end].trim());
        let col_def = rest[end..].trim();
        let position = parse_column_position(col_def);
        let col = parse_column_spec(col_def)?;
        return Some(AlterTableAction::ChangeColumn { old_name, column: col, position });
    }
    // DROP PRIMARY KEY
    if upper.starts_with("DROP PRIMARY KEY") {
        return Some(AlterTableAction::DropPrimaryKey);
    }
    // DROP COLUMN
    if upper.starts_with("DROP COLUMN ") || upper.starts_with("DROP ") {
        let rest = if upper.starts_with("DROP COLUMN ") {
            original["DROP COLUMN ".len()..].trim()
        } else {
            original["DROP ".len()..].trim()
        };
        let upper_rest = rest.to_ascii_uppercase();
        if upper_rest.starts_with("INDEX ") || upper_rest.starts_with("KEY ") {
            let name = strip_identifier_quotes(
                if upper_rest.starts_with("INDEX ") { rest["INDEX ".len()..].trim() }
                else { rest["KEY ".len()..].trim() }
            );
            return Some(AlterTableAction::DropIndex { name });
        }
        let column_name = strip_identifier_quotes(rest);
        return Some(AlterTableAction::DropColumn { column_name });
    }
    // DROP INDEX / KEY
    if upper.starts_with("DROP INDEX ") || upper.starts_with("DROP KEY ") {
        let rest = if upper.starts_with("DROP INDEX ") {
            original["DROP INDEX ".len()..].trim()
        } else {
            original["DROP KEY ".len()..].trim()
        };
        let name = strip_identifier_quotes(rest);
        return Some(AlterTableAction::DropIndex { name });
    }
    // RENAME COLUMN old TO new
    if upper.starts_with("RENAME COLUMN ") {
        let rest = original["RENAME COLUMN ".len()..].trim();
        let upper_rest = rest.to_ascii_uppercase();
        let to_pos = find_keyword_outside_quotes(&upper_rest, "TO")?;
        let old_name = strip_identifier_quotes(rest[..to_pos].trim());
        let new_name = strip_identifier_quotes(rest[to_pos + "TO".len()..].trim());
        return Some(AlterTableAction::RenameColumn { old_name, new_name });
    }
    // RENAME TO new_name
    if upper.starts_with("RENAME TO ") || upper.starts_with("RENAME ") {
        let rest = if upper.starts_with("RENAME TO ") {
            original["RENAME TO ".len()..].trim()
        } else {
            original["RENAME ".len()..].trim()
        };
        let new_name = parse_object_name(rest)?;
        return Some(AlterTableAction::RenameTo { new_name });
    }
    // ALTER COLUMN col SET DEFAULT val / DROP DEFAULT
    if upper.starts_with("ALTER COLUMN ") || upper.starts_with("ALTER ") {
        let rest = if upper.starts_with("ALTER COLUMN ") {
            original["ALTER COLUMN ".len()..].trim()
        } else {
            original["ALTER ".len()..].trim()
        };
        let upper_rest = rest.to_ascii_uppercase();
        if let Some(set_pos) = find_keyword_outside_quotes(&upper_rest, "SET DEFAULT") {
            let column_name = strip_identifier_quotes(rest[..set_pos].trim());
            let default_value = decode_identifier_or_literal(rest[set_pos + "SET DEFAULT".len()..].trim());
            return Some(AlterTableAction::SetColumnDefault { column_name, default_value });
        }
        if let Some(drop_pos) = find_keyword_outside_quotes(&upper_rest, "DROP DEFAULT") {
            let column_name = strip_identifier_quotes(rest[..drop_pos].trim());
            return Some(AlterTableAction::DropColumnDefault { column_name });
        }
    }
    // Table-level options: ENGINE, CHARACTER SET, CHARSET, COLLATE, ROW_FORMAT, CONVERT, DEFAULT ...
    // These may appear as comma-separated list, e.g.:
    //   ENGINE = FYDB, CHARACTER SET = utf8mb4, COLLATE = utf8mb4_general_ci, COMMENT = 'text'
    if upper.starts_with("ENGINE")
        || upper.starts_with("DEFAULT ")
        || upper.starts_with("CHARACTER SET")
        || upper.starts_with("CHARSET")
        || upper.starts_with("COLLATE")
        || upper.starts_with("ROW_FORMAT")
        || upper.starts_with("CONVERT")
    {
        return Some(parse_table_options(original));
    }
    // COMMENT = 'text' or COMMENT 'text' — may also carry trailing table options
    if upper.starts_with("COMMENT") {
        // Check for comma-separated table options after the COMMENT value
        if has_table_option_comma(original) {
            return Some(parse_table_options(original));
        }
        let rest = original["COMMENT".len()..].trim();
        // Skip optional '='
        let rest = if rest.starts_with('=') {
            rest[1..].trim()
        } else {
            rest
        };
        let comment = decode_identifier_or_literal(rest);
        return Some(AlterTableAction::Comment { comment });
    }
    None
}

/// Check if a table-options string contains commas outside quotes (indicating multiple options).
fn has_table_option_comma(s: &str) -> bool {
    find_operator_outside_quotes(s, ',').is_some()
}

/// Parse comma-separated table options, extracting only COMMENT (everything else is silently accepted).
fn parse_table_options(original: &str) -> AlterTableAction {
    let mut comment = None;
    for part in split_commas_outside_quotes(original) {
        let trimmed = part.trim();
        let upper_part = trimmed.to_ascii_uppercase();
        if upper_part.starts_with("COMMENT") {
            let rest = trimmed["COMMENT".len()..].trim();
            let rest = if rest.starts_with('=') {
                rest[1..].trim()
            } else {
                rest
            };
            comment = Some(decode_identifier_or_literal(rest));
        }
        // ENGINE, CHARACTER SET, CHARSET, COLLATE, ROW_FORMAT, CONVERT, DEFAULT are silently accepted
    }
    AlterTableAction::TableOptions { comment }
}

/// Split a string by commas that are outside quoted sections.
fn split_commas_outside_quotes(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < n {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            i += 1;
            while i < n {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b',' {
            parts.push(&s[start..i]);
            i += 1;
            start = i;
            continue;
        }
        i += 1;
    }
    if start <= n {
        parts.push(&s[start..]);
    }
    parts
}

pub fn parse_drop_user_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["DROP", "USER"]) {
        return None;
    }
    let rest = sql["DROP USER".len()..].trim();
    let (if_exists, rest) = if starts_with_words(rest, &["IF", "EXISTS"]) {
        (true, rest["IF EXISTS".len()..].trim())
    } else {
        (false, rest)
    };
    let username = strip_identifier_quotes(rest.trim().split('@').next().unwrap_or(rest));
    if username.is_empty() {
        return None;
    }
    Some(MinimalStatement::DropUser { username, if_exists })
}

pub fn parse_rename_table_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["RENAME", "TABLE"]) {
        return None;
    }
    let rest = sql["RENAME TABLE".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    let to_pos = find_keyword_outside_quotes(&upper, "TO")?;
    let name = parse_object_name(rest[..to_pos].trim())?;
    let new_name = parse_object_name(rest[to_pos + "TO".len()..].trim())?;
    Some(MinimalStatement::RenameTable { name, new_name })
}

pub fn parse_drop_database_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["DROP", "DATABASE"]) && !starts_with_words(sql, &["DROP", "SCHEMA"]) {
        return None;
    }
    let rest = if sql.to_ascii_uppercase().starts_with("DROP DATABASE") {
        sql["DROP DATABASE".len()..].trim()
    } else {
        sql["DROP SCHEMA".len()..].trim()
    };
    let (if_exists, rest) = if starts_with_words(rest, &["IF", "EXISTS"]) {
        (true, rest["IF EXISTS".len()..].trim())
    } else {
        (false, rest)
    };
    let name = strip_identifier_quotes(rest.trim());
    if name.is_empty() {
        return None;
    }
    Some(MinimalStatement::DropDatabase { name, if_exists })
}

pub fn parse_drop_table_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["DROP", "TABLE"]) {
        return None;
    }
    let rest = sql["DROP TABLE".len()..].trim();
    let (if_exists, rest) = if starts_with_words(rest, &["IF", "EXISTS"]) {
        (true, rest["IF EXISTS".len()..].trim())
    } else {
        (false, rest)
    };
    let name = parse_object_name(rest.trim())?;
    Some(MinimalStatement::DropTable { name, if_exists })
}

pub fn parse_create_database_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["CREATE", "DATABASE"]) && !starts_with_words(sql, &["CREATE", "SCHEMA"]) {
        return None;
    }
    let rest = if sql.to_ascii_uppercase().starts_with("CREATE DATABASE") {
        sql["CREATE DATABASE".len()..].trim()
    } else {
        sql["CREATE SCHEMA".len()..].trim()
    };
    let (if_not_exists, rest) = if starts_with_words(rest, &["IF", "NOT", "EXISTS"]) {
        (true, rest["IF NOT EXISTS".len()..].trim())
    } else {
        (false, rest)
    };
    // Strip optional CHARACTER SET and COLLATE clauses
    let name_end = rest.to_ascii_uppercase()
        .find(" CHARACTER ")
        .or_else(|| rest.to_ascii_uppercase().find(" COLLATE "))
        .or_else(|| rest.to_ascii_uppercase().find(" DEFAULT "))
        .unwrap_or(rest.len());
    let name = strip_identifier_quotes(rest[..name_end].trim());
    if name.is_empty() {
        return None;
    }
    Some(MinimalStatement::CreateDatabase { name, if_not_exists })
}

pub fn parse_truncate_table_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    if upper.starts_with("TRUNCATE TABLE ") {
        let rest = sql["TRUNCATE TABLE ".len()..].trim();
        let name = parse_object_name(rest)?;
        return Some(MinimalStatement::TruncateTable { name });
    }
    if upper.starts_with("TRUNCATE ") && !upper.starts_with("TRUNCATE TABLE") {
        let rest = sql["TRUNCATE ".len()..].trim();
        let name = parse_object_name(rest)?;
        return Some(MinimalStatement::TruncateTable { name });
    }
    None
}

pub fn parse_drop_index_statement(sql: &str) -> Option<MinimalStatement> {
    if !starts_with_words(sql, &["DROP", "INDEX"]) {
        return None;
    }
    let rest = sql["DROP INDEX".len()..].trim();
    let upper = rest.to_ascii_uppercase();
    let (if_exists, rest) = if starts_with_words(rest, &["IF", "EXISTS"]) {
        (true, rest["IF EXISTS".len()..].trim())
    } else {
        (false, rest)
    };
    let on_pos = find_keyword_outside_quotes(&rest.to_ascii_uppercase(), "ON")?;
    let index_name = strip_identifier_quotes(rest[..on_pos].trim());
    let table_str = rest[on_pos + "ON".len()..].trim();
    let table = parse_object_name(table_str)?;
    Some(MinimalStatement::DropIndex {
        name: index_name,
        table,
        if_exists,
    })
}

// ---------------------------------------------------------------------------
// Stored procedure / function parsers
// ---------------------------------------------------------------------------

/// Extracts the body between the outermost BEGIN...END pair.
/// Returns the entire raw body string (everything beginning at 'BEGIN').
fn extract_begin_end_body(sql: &str) -> Option<&str> {
    let upper = sql.to_ascii_uppercase();
    let begin_pos = find_keyword_outside_quotes(&upper, "BEGIN")?;
    // Find matching END (accounting for nested BEGIN...END)
    let tail = &sql[begin_pos..];
    let tail_upper = tail.to_ascii_uppercase();
    let mut depth: i32 = 0;
    let mut pos = 0_usize;
    let words: Vec<(usize, &str)> = {
        let mut v = Vec::new();
        let mut cur = 0;
        for chunk in tail_upper.split_whitespace() {
            // find the actual byte offset
            while cur < tail_upper.len() {
                if tail_upper[cur..].starts_with(chunk) {
                    v.push((cur, chunk));
                    cur += chunk.len();
                    break;
                }
                cur += 1;
            }
        }
        v
    };
    for (offset, word) in &words {
        let bare = word.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_');
        if bare == "BEGIN" {
            depth += 1;
            pos = *offset;
        } else if bare == "END" {
            depth -= 1;
            if depth == 0 {
                let end_byte = begin_pos + *offset + word.len();
                return Some(&sql[begin_pos..end_byte]);
            }
        }
    }
    // Fallback: take everything from BEGIN to end of string
    Some(&sql[begin_pos..])
}

/// Strip `CREATE DEFINER = ... <keyword>` → `CREATE <keyword> ...`
/// Returns `None` if no DEFINER clause is present.
fn strip_create_definer(sql: &str, upper: &str, keyword: &str) -> Option<String> {
    if !upper.starts_with("CREATE DEFINER") {
        return None;
    }
    // Find the target keyword (PROCEDURE / FUNCTION) after DEFINER clause
    let kw_pos = find_keyword_outside_quotes(upper, keyword)?;
    // Reconstruct as "CREATE <keyword> <rest>"
    Some(format!("CREATE {}", &sql[kw_pos..]))
}

pub fn parse_create_procedure_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    // Handle CREATE [DEFINER = ...] [OR REPLACE] PROCEDURE
    let sql_no_definer = strip_create_definer(sql, &upper, "PROCEDURE");
    let (sql_ref, upper_ref) = if let Some(ref s) = sql_no_definer {
        (s.as_str(), s.to_ascii_uppercase())
    } else {
        (sql, upper.clone())
    };
    let or_replace = upper_ref.starts_with("CREATE OR REPLACE PROCEDURE ")
        || upper_ref.starts_with("CREATE OR REPLACE PROCEDURE\t");
    let is_proc = or_replace
        || upper_ref.starts_with("CREATE PROCEDURE ")
        || upper_ref.starts_with("CREATE PROCEDURE\t");
    if !is_proc {
        return None;
    }
    let prefix = if or_replace {
        "CREATE OR REPLACE PROCEDURE"
    } else {
        "CREATE PROCEDURE"
    };
    let rest = sql_ref[prefix.len()..].trim();
    let open = rest.find('(')?;
    let name = parse_object_name(rest[..open].trim())?;
    let close = rest[open..].find(')')? + open;
    let params = rest[open + 1..close].trim().to_string();
    let after_params = rest[close + 1..].trim();
    let body = extract_begin_end_body(after_params)
        .unwrap_or(after_params)
        .to_string();
    Some(MinimalStatement::CreateProcedure {
        name,
        or_replace,
        params,
        body,
    })
}

pub fn parse_drop_procedure_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    if !upper.starts_with("DROP PROCEDURE") {
        return None;
    }
    let rest = sql["DROP PROCEDURE".len()..].trim();
    let upper_rest = rest.to_ascii_uppercase();
    let (if_exists, rest) = if starts_with_words(rest, &["IF", "EXISTS"]) {
        (true, rest["IF EXISTS".len()..].trim())
    } else {
        (false, rest)
    };
    let _ = upper_rest;
    let name = parse_object_name(rest)?;
    Some(MinimalStatement::DropProcedure { name, if_exists })
}

pub fn parse_call_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    if !upper.starts_with("CALL ") && !upper.starts_with("CALL\t") {
        return None;
    }
    let rest = sql["CALL".len()..].trim();
    let open = rest.find('(');
    let (name_str, args_str) = if let Some(open) = open {
        let close = rest.rfind(')')?;
        let name_str = rest[..open].trim();
        let args_str = rest[open + 1..close].trim();
        (name_str, args_str)
    } else {
        (rest, "")
    };
    let name = parse_object_name(name_str)?;
    let args: Vec<String> = if args_str.is_empty() {
        Vec::new()
    } else {
        split_top_level(args_str, ',')
            .into_iter()
            .map(|a| a.trim().to_string())
            .collect()
    };
    Some(MinimalStatement::CallProcedure { name, args })
}

pub fn parse_create_function_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    // Handle CREATE [DEFINER = ...] FUNCTION
    let sql_no_definer = strip_create_definer(sql, &upper, "FUNCTION");
    let (sql_ref, upper_ref) = if let Some(ref s) = sql_no_definer {
        (s.as_str(), s.to_ascii_uppercase())
    } else {
        (sql, upper.clone())
    };
    let or_replace = upper_ref.starts_with("CREATE OR REPLACE FUNCTION ");
    let is_fn = or_replace || upper_ref.starts_with("CREATE FUNCTION ");
    if !is_fn {
        return None;
    }
    let prefix = if or_replace {
        "CREATE OR REPLACE FUNCTION"
    } else {
        "CREATE FUNCTION"
    };
    let rest = sql_ref[prefix.len()..].trim();
    let open = rest.find('(')?;
    let name = parse_object_name(rest[..open].trim())?;
    let close = rest[open..].find(')')? + open;
    let params = rest[open + 1..close].trim().to_string();
    let after_params = rest[close + 1..].trim();
    let upper_after = after_params.to_ascii_uppercase();
    let (returns, body_part) = if let Some(ret_pos) = find_keyword_outside_quotes(&upper_after, "RETURNS") {
        let rest2 = after_params[ret_pos + "RETURNS".len()..].trim();
        // returns type is until BEGIN
        let upper2 = rest2.to_ascii_uppercase();
        if let Some(begin_pos) = find_keyword_outside_quotes(&upper2, "BEGIN") {
            (rest2[..begin_pos].trim().to_string(), rest2[begin_pos..].trim())
        } else {
            (rest2.to_string(), "")
        }
    } else {
        (String::new(), after_params)
    };
    let body = extract_begin_end_body(body_part)
        .unwrap_or(body_part)
        .to_string();
    Some(MinimalStatement::CreateFunction {
        name,
        or_replace,
        params,
        returns,
        body,
    })
}

pub fn parse_drop_function_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    if !upper.starts_with("DROP FUNCTION") {
        return None;
    }
    let rest = sql["DROP FUNCTION".len()..].trim();
    let (if_exists, rest) = if starts_with_words(rest, &["IF", "EXISTS"]) {
        (true, rest["IF EXISTS".len()..].trim())
    } else {
        (false, rest)
    };
    let name = parse_object_name(rest)?;
    Some(MinimalStatement::DropFunction { name, if_exists })
}

// ---------------------------------------------------------------------------
// Trigger parsers
// ---------------------------------------------------------------------------

pub fn parse_create_trigger_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    if !upper.starts_with("CREATE TRIGGER") && !upper.starts_with("CREATE DEFINER") {
        return None;
    }
    // Skip optional DEFINER = user@host
    let rest = if upper.starts_with("CREATE DEFINER") {
        let at_pos = find_keyword_outside_quotes(&upper, "TRIGGER")?;
        sql[at_pos..].trim()
    } else {
        sql["CREATE".len()..].trim()
    };
    let upper_rest = rest.to_ascii_uppercase();
    if !upper_rest.starts_with("TRIGGER") {
        return None;
    }
    let rest = rest["TRIGGER".len()..].trim();
    // trigger_name
    let tokens: Vec<&str> = rest.splitn(6, char::is_whitespace).filter(|s| !s.is_empty()).collect();
    // tokens: [name, timing, event, ON, table, ...]
    if tokens.len() < 5 {
        return None;
    }
    let name = strip_identifier_quotes(tokens[0]);
    let timing = tokens[1].to_ascii_uppercase();
    let event = tokens[2].to_ascii_uppercase();
    // tokens[3] should be ON
    if tokens[3].to_ascii_uppercase() != "ON" {
        return None;
    }
    let table_str = tokens[4];
    let table = parse_object_name(table_str)?;
    // Find FOR EACH ROW
    let upper_rest2 = rest.to_ascii_uppercase();
    let for_each_pos = find_keyword_outside_quotes(&upper_rest2, "FOR")?;
    let after_for = rest[for_each_pos..].trim();
    let upper_after = after_for.to_ascii_uppercase();
    // skip FOR EACH ROW
    let body_start = upper_after.find("ROW")? + "ROW".len();
    let body = after_for[body_start..].trim().to_string();
    Some(MinimalStatement::CreateTrigger {
        name,
        timing,
        event,
        table,
        body,
    })
}

pub fn parse_drop_trigger_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    if !upper.starts_with("DROP TRIGGER") {
        return None;
    }
    let rest = sql["DROP TRIGGER".len()..].trim();
    let (if_exists, rest) = if starts_with_words(rest, &["IF", "EXISTS"]) {
        (true, rest["IF EXISTS".len()..].trim())
    } else {
        (false, rest)
    };
    // Optional: trigger_name ON table_name
    let upper_rest = rest.to_ascii_uppercase();
    let (name, table) = if let Some(on_pos) = find_keyword_outside_quotes(&upper_rest, " ON ") {
        let n = strip_identifier_quotes(rest[..on_pos].trim());
        let t = parse_object_name(rest[on_pos + 4..].trim());
        (n, t)
    } else {
        (strip_identifier_quotes(rest.trim()), None)
    };
    Some(MinimalStatement::DropTrigger { name, table, if_exists })
}

// ---------------------------------------------------------------------------
// Event parsers
// ---------------------------------------------------------------------------

pub fn parse_create_event_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    // CREATE [DEFINER = ...] EVENT [IF NOT EXISTS] name ON SCHEDULE schedule DO body
    if !upper.starts_with("CREATE EVENT")
        && !upper.starts_with("CREATE DEFINER")
        && !upper.contains("EVENT ")
    {
        return None;
    }
    // Find EVENT keyword
    let event_pos = find_keyword_outside_quotes(&upper, "EVENT")?;
    let rest = sql[event_pos + "EVENT".len()..].trim();
    let upper_rest = rest.to_ascii_uppercase();
    let (if_not_exists, rest) = if starts_with_words(rest, &["IF", "NOT", "EXISTS"]) {
        (true, rest["IF NOT EXISTS".len()..].trim())
    } else {
        (false, rest)
    };
    let upper_rest2 = rest.to_ascii_uppercase();
    let on_pos = find_keyword_outside_quotes(&upper_rest2, "ON")?;
    // Make sure there is SCHEDULE after ON
    let after_on_check = rest[on_pos + "ON".len()..].trim();
    if !after_on_check.to_ascii_uppercase().starts_with("SCHEDULE") {
        return None;
    }
    let name = parse_object_name(rest[..on_pos].trim())?;
    let after_on = after_on_check["SCHEDULE".len()..].trim();
    let upper_after = after_on.to_ascii_uppercase();
    let do_pos = find_keyword_outside_quotes(&upper_after, "DO")?;
    let schedule = after_on[..do_pos].trim().to_string();
    let body = after_on[do_pos + "DO".len()..].trim().to_string();
    let _ = upper_rest;
    Some(MinimalStatement::CreateEvent {
        name,
        if_not_exists,
        schedule,
        body,
    })
}

pub fn parse_drop_event_statement(sql: &str) -> Option<MinimalStatement> {
    let upper = sql.to_ascii_uppercase();
    if !upper.starts_with("DROP EVENT") {
        return None;
    }
    let rest = sql["DROP EVENT".len()..].trim();
    let (if_exists, rest) = if starts_with_words(rest, &["IF", "EXISTS"]) {
        (true, rest["IF EXISTS".len()..].trim())
    } else {
        (false, rest)
    };
    let name = parse_object_name(rest)?;
    Some(MinimalStatement::DropEvent { name, if_exists })
}

/// Parse `PARTITION BY RANGE|LIST(column) (PARTITION p0 VALUES ...)` after the column section.
fn parse_partition_by_clause(rest: &str) -> Option<PartitionByClause> {
    let trimmed = rest.trim();
    let upper = trimmed.to_ascii_uppercase();
    if !upper.starts_with("PARTITION BY ") {
        return None;
    }
    let after_by = trimmed["PARTITION BY ".len()..].trim();
    let upper_after = after_by.to_ascii_uppercase();

    let (method, after_method) = if upper_after.starts_with("RANGE") {
        (PartitionByMethod::Range, after_by["RANGE".len()..].trim())
    } else if upper_after.starts_with("LIST") {
        (PartitionByMethod::List, after_by["LIST".len()..].trim())
    } else {
        return None;
    };

    // Next: (column)
    if !after_method.starts_with('(') {
        return None;
    }
    let col_close = after_method.find(')')?;
    let column = after_method[1..col_close].trim().to_string();
    if column.is_empty() {
        return None;
    }

    // Next: ( PARTITION definitions )
    let rest_after_col = after_method[col_close + 1..].trim();
    if !rest_after_col.starts_with('(') {
        return None;
    }
    let last_paren = rest_after_col.rfind(')')?;
    let defs_str = &rest_after_col[1..last_paren];
    let def_items = split_top_level(defs_str, ',');

    let mut partitions = Vec::new();
    for item in &def_items {
        let item = item.trim();
        if item.is_empty() { continue; }
        let upper_item = item.to_ascii_uppercase();
        if !upper_item.starts_with("PARTITION ") { return None; }
        let after_name_kw = item["PARTITION ".len()..].trim();

        // Determine boundary based on method
        if method == PartitionByMethod::Range {
            // PARTITION name VALUES LESS THAN (val) or VALUES LESS THAN MAXVALUE
            let vlt_pos = after_name_kw.to_ascii_uppercase().find("VALUES LESS THAN")?;
            let name = after_name_kw[..vlt_pos].trim().to_string();
            let boundary_str = after_name_kw[vlt_pos + "VALUES LESS THAN".len()..].trim();
            let boundary = if boundary_str.to_ascii_uppercase().starts_with("MAXVALUE") {
                "MAXVALUE".to_string()
            } else if boundary_str.starts_with('(') {
                let close = boundary_str.find(')')?;
                boundary_str[1..close].trim().to_string()
            } else {
                boundary_str.to_string()
            };
            partitions.push(PartitionByDef { name, boundary });
        } else {
            // PARTITION name VALUES IN (val1, val2, ...)
            let vin_pos = after_name_kw.to_ascii_uppercase().find("VALUES IN")?;
            let name = after_name_kw[..vin_pos].trim().to_string();
            let list_str = after_name_kw[vin_pos + "VALUES IN".len()..].trim();
            let boundary = if list_str.starts_with('(') {
                let close = list_str.rfind(')')?;
                list_str[1..close].trim().to_string()
            } else {
                list_str.to_string()
            };
            partitions.push(PartitionByDef { name, boundary });
        }
    }

    if partitions.is_empty() {
        return None;
    }

    Some(PartitionByClause { method, column, partitions })
}
