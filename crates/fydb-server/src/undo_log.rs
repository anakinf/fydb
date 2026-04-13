#![allow(dead_code)]

use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
};

use anyhow::{Context, Result};
use fydb_storage::{ColumnCatalog, IndexCatalog, Privilege, Row, TableCatalog};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UndoMutation {
    // ── DML inverse ──
    DeleteInsertedRow {
        schema: String,
        table: String,
        row_id: u64,
    },
    RestoreDeletedRow {
        schema: String,
        table: String,
        row: Row,
    },
    RestoreUpdatedRow {
        schema: String,
        table: String,
        before: Row,
        after_row_id: u64,
    },
    // ── DDL inverse ──
    DropCreatedDatabase {
        name: String,
    },
    RestoreDroppedDatabase {
        name: String,
        tables: Vec<(String, TableCatalog)>,
    },
    DropCreatedTable {
        schema: String,
        table: String,
    },
    RestoreDroppedTable {
        schema: String,
        table: String,
        table_catalog: TableCatalog,
    },
    RestoreTruncatedRows {
        schema: String,
        table: String,
        rows: Vec<Row>,
    },
    UndoAddColumn {
        schema: String,
        table: String,
        column_name: String,
    },
    UndoDropColumn {
        schema: String,
        table: String,
        column: ColumnCatalog,
        ordinal: usize,
        values: Vec<Option<String>>,
    },
    UndoModifyColumn {
        schema: String,
        table: String,
        old_name: String,
        old_column: ColumnCatalog,
    },
    UndoRenameColumn {
        schema: String,
        table: String,
        old_name: String,
        new_name: String,
    },
    UndoSetColumnDefault {
        schema: String,
        table: String,
        column_name: String,
        old_default: Option<String>,
    },
    UndoRenameTable {
        schema: String,
        table: String,
        old_schema: String,
        old_table: String,
    },
    UndoCreateIndex {
        schema: String,
        table: String,
        index_name: String,
    },
    UndoDropIndex {
        schema: String,
        table: String,
        index: IndexCatalog,
    },
    // ── User/Privilege inverse ──
    DropCreatedUser {
        username: String,
    },
    RestoreDroppedUser {
        username: String,
        #[serde(rename = "password_verifier", alias = "password")]
        password_verifier: String,
        superuser: bool,
    },
    UndoAlterUser {
        username: String,
        #[serde(rename = "old_password_verifier", alias = "old_password")]
        old_password_verifier: String,
    },
    UndoGrantPrivilege {
        username: String,
        privilege: Privilege,
        database: Option<String>,
        table: Option<String>,
    },
    UndoRevokePrivilege {
        username: String,
        privilege: Privilege,
        database: Option<String>,
        table: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoRecord {
    pub transaction_id: u64,
    pub mutations: Vec<UndoMutation>,
}

pub fn load_undo_records(path: &Path) -> Result<Vec<UndoRecord>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to open undo log {}", path.display()));
        }
    };

    let raw = String::from_utf8_lossy(&bytes);
    let non_empty_lines = raw
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .collect::<Vec<_>>();
    let last_line_number = non_empty_lines.last().map(|(line_number, _)| *line_number);
    let mut records = Vec::new();
    for (line_number, line) in non_empty_lines {
        let record = serde_json::from_str::<UndoRecord>(line).with_context(|| {
            format!(
                "failed to parse undo log line {} from {}",
                line_number + 1,
                path.display()
            )
        });
        match record {
            Ok(record) => records.push(record),
            Err(_) if Some(line_number) == last_line_number => break,
            Err(error) => return Err(error),
        }
    }

    Ok(records)
}

pub fn append_undo_record(path: &Path, record: &UndoRecord) -> Result<()> {
    ensure_parent_dir(path)?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("failed to open undo log {}", path.display()))?;
    serde_json::to_writer(&mut file, record).context("failed to serialize undo record")?;
    file.write_all(b"\n")
        .with_context(|| format!("failed to append newline to undo log {}", path.display()))?;
    file.flush()
        .with_context(|| format!("failed to flush undo log {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("failed to sync undo log {}", path.display()))?;
    sync_parent_dir(path)?;
    Ok(())
}

pub fn truncate_undo_log(path: &Path) -> Result<()> {
    ensure_parent_dir(path)?;
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .with_context(|| format!("failed to open undo log {}", path.display()))?;
    file.flush()
        .with_context(|| format!("failed to flush truncated undo log {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("failed to sync truncated undo log {}", path.display()))?;
    sync_parent_dir(path)
}

fn ensure_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create parent directory {}", parent.display()))?;
    }
    Ok(())
}

fn sync_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::File::open(parent)
            .with_context(|| format!("failed to open parent directory {}", parent.display()))?
            .sync_all()
            .with_context(|| format!("failed to sync parent directory {}", parent.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    use fydb_storage::Row;

    use super::{append_undo_record, load_undo_records, truncate_undo_log, UndoMutation, UndoRecord};

    fn temp_file(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should work")
            .as_nanos();
        std::env::temp_dir().join(format!("fydb-{name}-{unique}.undo"))
    }

    #[test]
    fn undo_log_round_trip() {
        let path = temp_file("undo-roundtrip");
        let record = UndoRecord {
            transaction_id: 7,
            mutations: vec![
                UndoMutation::DeleteInsertedRow {
                    schema: "default".to_string(),
                    table: "users".to_string(),
                    row_id: 3,
                },
                UndoMutation::RestoreUpdatedRow {
                    schema: "default".to_string(),
                    table: "users".to_string(),
                    before: Row {
                        values: vec!["1".to_string(), "alice".to_string()],
                        row_id: 1,
                        created_transaction_id: 2,
                        deleted_transaction_id: Some(7),
                        previous_version_row_id: None,
                        lsn: 0,
                    },
                    after_row_id: 2,
                },
            ],
        };

        append_undo_record(&path, &record).expect("append should work");
        let loaded = load_undo_records(&path).expect("load should work");
        assert_eq!(loaded, vec![record]);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn truncate_undo_log_clears_records() {
        let path = temp_file("undo-truncate");
        let record = UndoRecord {
            transaction_id: 1,
            mutations: vec![UndoMutation::RestoreDeletedRow {
                schema: "default".to_string(),
                table: "users".to_string(),
                row: Row::new(1, vec!["1".to_string()], 1, None),
            }],
        };
        append_undo_record(&path, &record).expect("append should work");
        truncate_undo_log(&path).expect("truncate should work");
        assert!(load_undo_records(&path).expect("load should work").is_empty());
        let _ = fs::remove_file(path);
    }
}
