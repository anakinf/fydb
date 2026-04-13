use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
};

use anyhow::{Context, Result};
use fydb_storage::{
    Catalog, ColumnCatalog, EventCatalog, Privilege, ProcedureCatalog, RowPredicate, RowUpdate,
    TriggerCatalog, normalize_mysql_native_password_verifier,
};
use serde::{Deserialize, Serialize};

fn default_redo_log_epoch() -> u64 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mutation {
    CreateDatabase { name: String },
    DropDatabase { name: String },
    CreateUser {
        username: String,
        #[serde(rename = "password_verifier", alias = "password")]
        password_verifier: String,
        superuser: bool,
    },
    AlterUser {
        username: String,
        #[serde(rename = "password_verifier", alias = "password")]
        password_verifier: String,
    },
    DropUser {
        username: String,
    },
    CreateTable {
        schema: String,
        table: String,
        columns: Vec<ColumnCatalog>,
    },
    DropTable {
        schema: String,
        table: String,
    },
    TruncateTable {
        schema: String,
        table: String,
    },
    AlterTableAddColumn {
        schema: String,
        table: String,
        column: ColumnCatalog,
        default_value: Option<String>,
    },
    AlterTableModifyColumn {
        schema: String,
        table: String,
        old_name: String,
        column: ColumnCatalog,
    },
    AlterTableSetColumnDefault {
        schema: String,
        table: String,
        column_name: String,
        default_value: Option<String>,
    },
    AlterTableDropColumn {
        schema: String,
        table: String,
        column_name: String,
    },
    AlterTableRenameColumn {
        schema: String,
        table: String,
        old_name: String,
        new_name: String,
    },
    RenameTable {
        schema: String,
        table: String,
        new_schema: String,
        new_table: String,
    },
    AlterTableComment {
        schema: String,
        table: String,
        comment: String,
    },
    CreateIndex {
        schema: String,
        table: String,
        index_name: String,
        columns: Vec<String>,
        unique: bool,
    },
    DropIndex {
        schema: String,
        table: String,
        index_name: String,
    },
    InsertRow {
        schema: String,
        table: String,
        values: Vec<String>,
    },
    UpdateRows {
        schema: String,
        table: String,
        updates: Vec<RowUpdate>,
        predicates: Vec<RowPredicate>,
        limit: Option<usize>,
    },
    DeleteRows {
        schema: String,
        table: String,
        predicates: Vec<RowPredicate>,
        limit: Option<usize>,
    },
    GrantPrivilege {
        username: String,
        privilege: Privilege,
        database: Option<String>,
        table: Option<String>,
    },
    RevokePrivilege {
        username: String,
        privilege: Privilege,
        database: Option<String>,
        table: Option<String>,
    },
    CreateProcedure {
        database: String,
        name: String,
        params: String,
        body: String,
        definer: String,
        is_function: bool,
        returns: String,
        or_replace: bool,
    },
    DropProcedure {
        database: String,
        name: String,
        if_exists: bool,
        is_function: bool,
    },
    CreateTrigger {
        database: String,
        name: String,
        timing: String,
        event: String,
        table_name: String,
        body: String,
        definer: String,
    },
    DropTrigger {
        database: String,
        name: String,
        if_exists: bool,
    },
    CreateEvent {
        database: String,
        name: String,
        schedule: String,
        body: String,
        definer: String,
        enabled: bool,
        if_not_exists: bool,
    },
    DropEvent {
        database: String,
        name: String,
        if_exists: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedoRecord {
    #[serde(default = "default_redo_log_epoch")]
    pub log_epoch: u64,
    pub transaction_id: u64,
    /// Monotonically increasing log sequence number assigned at write time.
    /// Used to establish WAL-before-flush ordering for page eviction.
    #[serde(default)]
    pub lsn: u64,
    pub mutations: Vec<Mutation>,
}

impl Mutation {
    fn normalize_password_verifiers(&mut self) -> bool {
        match self {
            Self::CreateUser {
                password_verifier, ..
            }
            | Self::AlterUser {
                password_verifier, ..
            } => {
                let normalized = normalize_mysql_native_password_verifier(password_verifier);
                if normalized != *password_verifier {
                    *password_verifier = normalized;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }
}

impl RedoRecord {
    fn normalize_password_verifiers(&mut self) -> bool {
        let mut changed = false;
        for mutation in &mut self.mutations {
            changed |= mutation.normalize_password_verifiers();
        }
        changed
    }
}

#[allow(dead_code)] // Convenience wrapper for crash recovery tooling
pub fn load_redo_records(path: &Path) -> Result<Vec<RedoRecord>> {
    let (records, _) = load_redo_records_with_metadata(path)?;
    Ok(records)
}

pub fn load_redo_records_with_metadata(path: &Path) -> Result<(Vec<RedoRecord>, bool)> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok((Vec::new(), false)),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to open redo log {}", path.display()));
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
    let mut changed = false;
    for (line_number, line) in non_empty_lines {
        let record = serde_json::from_str::<RedoRecord>(line).with_context(|| {
            format!(
                "failed to parse redo log line {} from {}",
                line_number + 1,
                path.display()
            )
        });
        match record {
            Ok(mut record) => {
                changed |= record.normalize_password_verifiers();
                records.push(record);
            }
            Err(_) if Some(line_number) == last_line_number => break,
            Err(error) => return Err(error),
        }
    }

    Ok((records, changed))
}

pub fn rewrite_redo_log(path: &Path, records: &[RedoRecord]) -> Result<()> {
    truncate_redo_log(path)?;
    for record in records {
        append_redo_record(path, record)?;
    }
    Ok(())
}

pub fn append_redo_record(path: &Path, record: &RedoRecord) -> Result<()> {
    ensure_parent_dir(path)?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("failed to open redo log {}", path.display()))?;
    serde_json::to_writer(&mut file, record).context("failed to serialize redo record")?;
    file.write_all(b"\n")
        .with_context(|| format!("failed to append newline to redo log {}", path.display()))?;
    file.flush()
        .with_context(|| format!("failed to flush redo log {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("failed to sync redo log {}", path.display()))?;
    sync_parent_dir(path)?;
    Ok(())
}

pub fn truncate_redo_log(path: &Path) -> Result<()> {
    ensure_parent_dir(path)?;
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .with_context(|| format!("failed to open redo log {}", path.display()))?;
    file.flush()
        .with_context(|| format!("failed to flush truncated redo log {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("failed to sync truncated redo log {}", path.display()))?;
    sync_parent_dir(path)
}

pub fn replay_records(catalog: &mut Catalog, records: &[RedoRecord]) -> Result<()> {
    for record in records {
        for mutation in &record.mutations {
            apply_mutation_with_transaction_id(catalog, mutation, record.transaction_id).with_context(|| {
                format!(
                    "failed to replay mutation from transaction {}",
                    record.transaction_id
                )
            })?;
        }
    }
    Ok(())
}

#[allow(dead_code)]
pub fn apply_mutation(catalog: &mut Catalog, mutation: &Mutation) -> Result<()> {
    apply_mutation_with_transaction_id(catalog, mutation, 0)
}

pub fn apply_mutation_with_transaction_id(
    catalog: &mut Catalog,
    mutation: &Mutation,
    transaction_id: u64,
) -> Result<()> {
    match mutation {
        Mutation::CreateDatabase { name } => {
            catalog.create_database(name);
        }
        Mutation::DropDatabase { name } => {
            catalog
                .drop_database(name)
                .with_context(|| format!("drop database {}", name))?;
        }
        Mutation::CreateUser {
            username,
            password_verifier,
            superuser,
        } => {
            catalog
                .create_user_with_verifier(username, password_verifier, *superuser)
                .with_context(|| format!("create user {}", username))?;
        }
        Mutation::AlterUser {
            username,
            password_verifier,
        } => {
            catalog
                .alter_user_password_verifier(username, password_verifier)
                .with_context(|| format!("alter user {}", username))?;
        }
        Mutation::DropUser { username } => {
            catalog
                .drop_user(username)
                .with_context(|| format!("drop user {}", username))?;
        }
        Mutation::CreateTable {
            schema,
            table,
            columns,
        } => {
            catalog
                .create_table(schema, table, columns.clone())
                .with_context(|| format!("create table {}.{}", schema, table))?;
        }
        Mutation::DropTable { schema, table } => {
            catalog
                .drop_table(schema, table)
                .with_context(|| format!("drop table {}.{}", schema, table))?;
        }
        Mutation::TruncateTable { schema, table } => {
            catalog
                .truncate_table(schema, table)
                .with_context(|| format!("truncate table {}.{}", schema, table))?;
        }
        Mutation::AlterTableAddColumn {
            schema,
            table,
            column,
            default_value,
        } => {
            catalog
                .add_column(schema, table, column.clone(), default_value.clone())
                .with_context(|| format!("alter table {}.{} add column {}", schema, table, column.name))?;
        }
        Mutation::AlterTableModifyColumn {
            schema,
            table,
            old_name,
            column,
        } => {
            catalog
                .modify_column(schema, table, old_name, column.clone())
                .with_context(|| {
                    format!(
                        "alter table {}.{} modify column {} to {} {}",
                        schema, table, old_name, column.name, column.data_type
                    )
                })?;
        }
        Mutation::AlterTableSetColumnDefault {
            schema,
            table,
            column_name,
            default_value,
        } => {
            catalog
                .set_column_default(schema, table, column_name, default_value.clone())
                .with_context(|| {
                    format!(
                        "alter table {}.{} alter column {} {} default",
                        schema,
                        table,
                        column_name,
                        if default_value.is_some() { "set" } else { "drop" }
                    )
                })?;
        }
        Mutation::AlterTableDropColumn {
            schema,
            table,
            column_name,
        } => {
            catalog
                .drop_column(schema, table, column_name)
                .with_context(|| format!("alter table {}.{} drop column {}", schema, table, column_name))?;
        }
        Mutation::AlterTableRenameColumn {
            schema,
            table,
            old_name,
            new_name,
        } => {
            catalog
                .rename_column(schema, table, old_name, new_name)
                .with_context(|| {
                    format!(
                        "alter table {}.{} rename column {} to {}",
                        schema, table, old_name, new_name
                    )
                })?;
        }
        Mutation::RenameTable {
            schema,
            table,
            new_schema,
            new_table,
        } => {
            catalog
                .rename_table(schema, table, new_schema, new_table)
                .with_context(|| {
                    format!(
                        "rename table {}.{} to {}.{}",
                        schema, table, new_schema, new_table
                    )
                })?;
        }
        Mutation::AlterTableComment {
            schema,
            table,
            comment,
        } => {
            catalog
                .set_table_comment(schema, table, comment)
                .with_context(|| {
                    format!("set comment on {}.{}", schema, table)
                })?;
        }
        Mutation::CreateIndex {
            schema,
            table,
            index_name,
            columns,
            unique,
        } => {
            catalog
                .create_index(schema, table, index_name, columns.clone(), *unique)
                .with_context(|| format!("create index {} on {}.{}", index_name, schema, table))?;
        }
        Mutation::DropIndex {
            schema,
            table,
            index_name,
        } => {
            catalog
                .drop_index(schema, table, index_name)
                .with_context(|| format!("drop index {} on {}.{}", index_name, schema, table))?;
        }
        Mutation::InsertRow {
            schema,
            table,
            values,
        } => {
            catalog
                .insert_row_versioned(schema, table, values.clone(), transaction_id)
                .with_context(|| format!("insert row into {}.{}", schema, table))?;
        }
        Mutation::UpdateRows {
            schema,
            table,
            updates,
            predicates,
            limit,
        } => {
            catalog
                .update_rows_versioned_limited(schema, table, updates, predicates, *limit, transaction_id)
                .with_context(|| format!("update rows in {}.{}", schema, table))?;
        }
        Mutation::DeleteRows {
            schema,
            table,
            predicates,
            limit,
        } => {
            catalog
                .delete_rows_versioned_limited(schema, table, predicates, *limit, transaction_id)
                .with_context(|| format!("delete rows from {}.{}", schema, table))?;
        }
        Mutation::GrantPrivilege {
            username,
            privilege,
            database,
            table,
        } => {
            catalog
                .grant_privilege(username, *privilege, database.clone(), table.clone())
                .with_context(|| format!("grant privilege to {}", username))?;
        }
        Mutation::RevokePrivilege {
            username,
            privilege,
            database,
            table,
        } => {
            catalog
                .revoke_privilege(username, *privilege, database.clone(), table.clone())
                .with_context(|| format!("revoke privilege from {}", username))?;
        }
        Mutation::CreateProcedure {
            database,
            name,
            params,
            body,
            definer,
            is_function,
            returns,
            or_replace,
        } => {
            let proc = ProcedureCatalog {
                name: name.clone(),
                params: params.clone(),
                body: body.clone(),
                definer: definer.clone(),
                is_function: *is_function,
                returns: returns.clone(),
            };
            catalog
                .create_procedure(database, proc, *or_replace)
                .with_context(|| format!("create procedure {}.{}", database, name))?;
        }
        Mutation::DropProcedure {
            database,
            name,
            if_exists,
            ..
        } => {
            catalog
                .drop_procedure(database, name, *if_exists)
                .with_context(|| format!("drop procedure {}.{}", database, name))?;
        }
        Mutation::CreateTrigger {
            database,
            name,
            timing,
            event,
            table_name,
            body,
            definer,
        } => {
            let trigger = TriggerCatalog {
                name: name.clone(),
                timing: timing.clone(),
                event: event.clone(),
                table_name: table_name.clone(),
                body: body.clone(),
                definer: definer.clone(),
            };
            catalog
                .create_trigger(database, trigger, false)
                .with_context(|| format!("create trigger {}.{}", database, name))?;
        }
        Mutation::DropTrigger {
            database,
            name,
            if_exists,
        } => {
            catalog
                .drop_trigger(database, name, *if_exists)
                .with_context(|| format!("drop trigger {}.{}", database, name))?;
        }
        Mutation::CreateEvent {
            database,
            name,
            schedule,
            body,
            definer,
            enabled,
            if_not_exists,
        } => {
            let ev = EventCatalog {
                name: name.clone(),
                schedule: schedule.clone(),
                body: body.clone(),
                definer: definer.clone(),
                enabled: *enabled,
            };
            catalog
                .create_event(database, ev, *if_not_exists)
                .with_context(|| format!("create event {}.{}", database, name))?;
        }
        Mutation::DropEvent {
            database,
            name,
            if_exists,
        } => {
            catalog
                .drop_event(database, name, *if_exists)
                .with_context(|| format!("drop event {}.{}", database, name))?;
        }
    }

    Ok(())
}

fn ensure_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create redo log directory {}", parent.display()))?;
    }
    Ok(())
}

fn sync_parent_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        fs::File::open(parent)
            .with_context(|| format!("failed to open directory {}", parent.display()))?
            .sync_all()
            .with_context(|| format!("failed to sync directory {}", parent.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    use fydb_storage::Catalog;

    use super::{Mutation, RedoRecord, append_redo_record, load_redo_records, replay_records, truncate_redo_log};

    #[test]
    fn append_load_and_replay_redo_records() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after unix epoch")
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("fydb-redo-test-{unique}"));
        let redo_path = temp_dir.join("redo.log");

        let record = RedoRecord {
            log_epoch: 1,
            transaction_id: 1,
            lsn: 0,
            mutations: vec![
                Mutation::CreateUser {
                    username: "alice".to_string(),
                    password_verifier: "*2470C0C06DEE42FD1618BB99005ADCA2EC9D1E19".to_string(),
                    superuser: false,
                },
                Mutation::CreateTable {
                    schema: "default".to_string(),
                    table: "users".to_string(),
                    columns: vec![fydb_storage::ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
                        default_value: None,
                        auto_increment: false,
                    }],
                },
                Mutation::CreateIndex {
                    schema: "default".to_string(),
                    table: "users".to_string(),
                    index_name: "idx_users_id".to_string(),
                    columns: vec!["id".to_string()],
                    unique: true,
                },
                Mutation::InsertRow {
                    schema: "default".to_string(),
                    table: "users".to_string(),
                    values: vec!["1".to_string()],
                },
            ],
        };

        append_redo_record(&redo_path, &record).expect("redo record should append");
        let loaded = load_redo_records(&redo_path).expect("redo records should load");
        assert_eq!(loaded, vec![record.clone()]);

        let mut catalog = Catalog::bootstrap();
        replay_records(&mut catalog, &loaded).expect("redo should replay");
        assert!(catalog.user_exists("alice"));
        let table = catalog
            .get_table("default", "users")
            .expect("table should exist after replay");
        assert_eq!(table.rows.len(), 1);

        truncate_redo_log(&redo_path).expect("redo log should truncate");
        assert!(load_redo_records(&redo_path)
            .expect("redo records should reload")
            .is_empty());

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn load_redo_records_ignores_trailing_partial_record() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after unix epoch")
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("fydb-redo-tail-test-{unique}"));
        let redo_path = temp_dir.join("redo.log");

        fs::create_dir_all(&temp_dir).expect("temp dir should exist");
        fs::write(
            &redo_path,
            concat!(
                "{\"log_epoch\":1,\"transaction_id\":1,\"mutations\":[]}\n",
                "{\"log_epoch\":1,\"transaction_id\":2"
            ),
        )
        .expect("redo log should be written");

        let loaded = load_redo_records(&redo_path).expect("redo loader should ignore torn tail");
        assert_eq!(
            loaded,
            vec![RedoRecord {
                log_epoch: 1,
                transaction_id: 1,
                lsn: 0,
                mutations: Vec::new(),
            }]
        );

        let _ = fs::remove_dir_all(temp_dir);
    }
}
