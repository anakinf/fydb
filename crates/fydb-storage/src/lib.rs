mod bplus_tree;
mod buffer_pool;
mod page;
mod pager;
pub mod partition;
mod record;
mod record_codec;
pub mod spatial;
mod table_heap;

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::atomic::{AtomicI64, Ordering as AtomicOrdering},
    time::SystemTime,
};

pub use bplus_tree::BPlusTree;
pub use buffer_pool::{BufferPool, BufferPoolError, BufferPoolStats};
pub use page::{Page, PageId, PAGE_SIZE};
pub use pager::{Pager, PagerError};
pub use record::{SlotId, SlottedPage, SlottedPageError};
pub use record_codec::{decode_row_record, encode_row_record, RecordCodecError};
pub use table_heap::{HeapRecordId, TableHeap, TableHeapError};

use sha1::{Digest, Sha1};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The internal sentinel value used to represent SQL NULL inside `Row.values`.
/// Using `"\0"` (a single NUL byte) instead of `""` so that genuine empty
/// strings (`''`) are distinguishable from NULL.
pub const NULL_SENTINEL: &str = "\0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnCatalog {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    #[serde(default)]
    pub default_value: Option<String>,
    #[serde(default)]
    pub auto_increment: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexCatalog {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    #[serde(default)]
    pub entries: BTreeMap<String, Vec<u64>>,
    /// In-memory B+Tree mirror used for efficient range scans.
    /// Built from `entries` during index rebuild; not serialized.
    #[serde(skip)]
    pub btree: Option<BPlusTree<String, Vec<u64>>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub values: Vec<String>,
    #[serde(default)]
    pub row_id: u64,
    #[serde(default)]
    pub created_transaction_id: u64,
    #[serde(default)]
    pub deleted_transaction_id: Option<u64>,
    #[serde(default)]
    pub previous_version_row_id: Option<u64>,
    /// LSN of the redo record that last modified this row version.
    /// Used to correlate row versions with WAL position for recovery and MVCC purge.
    #[serde(default)]
    pub lsn: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowPredicate {
    pub column: String,
    #[serde(default)]
    pub operator: PredicateOperator,
    pub value: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PredicateOperator {
    #[default]
    Eq,
    NotEq,
    Lt,
    Lte,
    Gt,
    Gte,
    Like,
    NotLike,
    IsNull,
    IsNotNull,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowUpdate {
    pub column: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableCatalog {
    pub name: String,
    pub columns: Vec<ColumnCatalog>,
    #[serde(default)]
    pub indexes: Vec<IndexCatalog>,
    #[serde(default = "default_next_row_id")]
    pub next_row_id: u64,
    pub rows: Vec<Row>,
    #[serde(default = "default_rows_loaded", skip)]
    pub rows_loaded: bool,
    #[serde(default, skip)]
    pub heap_path: Option<String>,
    /// Optional partition specification for the table.
    #[serde(default)]
    pub partition_spec: Option<partition::PartitionSpec>,
    /// Optional table comment.
    #[serde(default)]
    pub comment: Option<String>,
    /// Table creation timestamp (ISO 8601).
    #[serde(default)]
    pub created_at: Option<String>,
    /// Last modification timestamp (ISO 8601).
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseCatalog {
    pub name: String,
    pub tables: BTreeMap<String, TableCatalog>,
    #[serde(default)]
    pub procedures: BTreeMap<String, ProcedureCatalog>,
    #[serde(default)]
    /// Key: "<timing>.<event>.<trigger_name>" for deterministic ordering
    pub triggers: BTreeMap<String, TriggerCatalog>,
    #[serde(default)]
    pub events: BTreeMap<String, EventCatalog>,
    /// Views: name -> SELECT body SQL
    #[serde(default)]
    pub views: BTreeMap<String, String>,
}

/// A stored procedure entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcedureCatalog {
    pub name: String,
    /// Raw parameter-list string, e.g. "IN p1 INT, IN p2 VARCHAR(255)"
    pub params: String,
    /// Raw body (everything between BEGIN and END, inclusive of the keywords)
    pub body: String,
    pub definer: String,
    pub is_function: bool,
    /// RETURNS type for functions; empty for procedures
    pub returns: String,
}

/// A trigger entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerCatalog {
    pub name: String,
    /// BEFORE or AFTER
    pub timing: String,
    /// INSERT, UPDATE, or DELETE
    pub event: String,
    /// The table this trigger belongs to
    pub table_name: String,
    /// Raw trigger body
    pub body: String,
    pub definer: String,
}

/// An event (scheduled task) entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventCatalog {
    pub name: String,
    /// Raw schedule expression, e.g. "EVERY 1 HOUR" or "AT '2026-01-01 00:00:00'"
    pub schedule: String,
    pub body: String,
    pub definer: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Privilege {
    Select,
    Insert,
    Update,
    Delete,
    Create,
    Drop,
    Alter,
    Index,
    Super,
    All,
}

impl Privilege {
    pub fn as_sql(self) -> &'static str {
        match self {
            Self::Select => "SELECT",
            Self::Insert => "INSERT",
            Self::Update => "UPDATE",
            Self::Delete => "DELETE",
            Self::Create => "CREATE",
            Self::Drop => "DROP",
            Self::Alter => "ALTER",
            Self::Index => "INDEX",
            Self::Super => "SUPER",
            Self::All => "ALL PRIVILEGES",
        }
    }

    pub fn all_dml_privileges() -> Vec<Privilege> {
        vec![
            Privilege::Select,
            Privilege::Insert,
            Privilege::Update,
            Privilege::Delete,
            Privilege::Create,
            Privilege::Drop,
            Privilege::Alter,
            Privilege::Index,
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivilegeGrant {
    pub privilege: Privilege,
    pub database: Option<String>,
    pub table: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserCatalog {
    pub username: String,
    #[serde(rename = "password_verifier", alias = "password")]
    pub password_verifier: String,
    pub superuser: bool,
    #[serde(default)]
    pub grants: Vec<PrivilegeGrant>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    #[serde(default)]
    databases: BTreeMap<String, DatabaseCatalog>,
    #[serde(default)]
    users: BTreeMap<String, UserCatalog>,
    #[serde(default, skip)]
    data_dir: Option<String>,
}

impl Row {
    pub fn new(
        row_id: u64,
        values: Vec<String>,
        created_transaction_id: u64,
        previous_version_row_id: Option<u64>,
    ) -> Self {
        Self {
            values,
            row_id,
            created_transaction_id,
            deleted_transaction_id: None,
            previous_version_row_id,
            lsn: 0,
        }
    }

    pub fn is_live(&self) -> bool {
        self.deleted_transaction_id.is_none()
    }

    pub fn is_visible_at(&self, transaction_id: u64) -> bool {
        self.created_transaction_id <= transaction_id
            && self
                .deleted_transaction_id
                .is_none_or(|deleted_transaction_id| deleted_transaction_id > transaction_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CatalogError {
    #[error("database '{0}' not found")]
    DatabaseNotFound(String),
    #[error("database '{0}' already exists")]
    DatabaseExists(String),
    #[error("table '{0}' already exists")]
    TableExists(String),
    #[error("table '{0}' not found")]
    TableNotFound(String),
    #[error("duplicate column name '{0}'")]
    ColumnExists(String),
    #[error("column '{0}' not found")]
    ColumnNotFound(String),
    #[error("duplicate key name '{0}'")]
    IndexExists(String),
    #[error("can't drop index '{0}'; check that it exists")]
    IndexNotFound(String),
    #[error("duplicate entry for unique index '{0}'")]
    UniqueIndexViolation(String),
    #[error("column count mismatch: expected {expected}, got {actual}")]
    ColumnCountMismatch { expected: usize, actual: usize },
    #[error("user '{0}' already exists")]
    UserExists(String),
    #[error("user '{0}' not found")]
    UserNotFound(String),
    #[error("{0}")]
    InvalidAlter(String),
    #[error("procedure '{0}' already exists")]
    ProcedureExists(String),
    #[error("procedure '{0}' not found")]
    ProcedureNotFound(String),
    #[error("trigger '{0}' already exists")]
    TriggerExists(String),
    #[error("trigger '{0}' not found")]
    TriggerNotFound(String),
    #[error("event '{0}' already exists")]
    EventExists(String),
    #[error("event '{0}' not found")]
    EventNotFound(String),
}

impl Catalog {
    pub fn bootstrap() -> Self {
        let mut catalog = Self {
            databases: BTreeMap::new(),
            users: bootstrap_user_map(),
            data_dir: None,
        };
        catalog.ensure_builtin_databases();
        catalog
    }

    pub fn attach_data_dir(&mut self, data_dir: &Path, unload_heap_backed_rows: bool) {
        let data_dir_str = data_dir.to_string_lossy().to_string();
        self.data_dir = Some(data_dir_str.clone());
        for (database_name, database) in &mut self.databases {
            for (table_name, table) in &mut database.tables {
                let heap_path = Path::new(&data_dir_str)
                    .join(format!("{}.{}.heap", database_name, table_name));
                table.heap_path = Some(heap_path.to_string_lossy().to_string());
                if unload_heap_backed_rows && heap_path.exists() {
                    table.rows.clear();
                    table.rows_loaded = false;
                    for index in &mut table.indexes {
                        index.btree = None;
                    }
                } else {
                    table.rows_loaded = true;
                }
            }
        }
    }

    pub fn materialize_all_rows(&self) -> Result<Catalog, CatalogError> {
        let mut materialized = self.clone();
        let table_names = materialized
            .databases
            .iter()
            .flat_map(|(database_name, database)| {
                database
                    .tables
                    .keys()
                    .map(|table_name| (database_name.clone(), table_name.clone()))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        for (database_name, table_name) in table_names {
            materialized.ensure_table_rows_loaded_mut(&database_name, &table_name)?;
        }
        Ok(materialized)
    }

    pub fn compact_heap_backed_rows(&mut self) {
        for database in self.databases.values_mut() {
            for table in database.tables.values_mut() {
                if table.heap_path.is_some() {
                    table.rows.clear();
                    table.rows_loaded = false;
                    for index in &mut table.indexes {
                        index.btree = None;
                    }
                }
            }
        }
    }

    fn load_rows_from_heap_path(path: &str) -> Result<Vec<Row>, CatalogError> {
        let mut heap = TableHeap::open(path, 64)
            .map_err(|error| CatalogError::InvalidAlter(format!("failed to open heap file {path}: {error}")))?;
        let page_count = heap.page_count()
            .map_err(|error| CatalogError::InvalidAlter(format!("failed to read heap page count {path}: {error}")))?;
        let mut rows = Vec::new();
        for page_id in 0..page_count {
            let page_rows = heap.read_all_rows_in_page(page_id)
                .map_err(|error| CatalogError::InvalidAlter(format!("failed to read heap page {page_id} from {path}: {error}")))?;
            rows.extend(page_rows);
        }
        Ok(rows)
    }

    fn ensure_table_rows_loaded_mut(&mut self, database: &str, table: &str) -> Result<(), CatalogError> {
        let database_catalog = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table_catalog = database_catalog
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;
        if !table_catalog.rows_loaded {
            if let Some(path) = table_catalog.heap_path.clone() {
                if Path::new(&path).exists() {
                    table_catalog.rows = Self::load_rows_from_heap_path(&path)?;
                }
            }
            table_catalog.rows_loaded = true;
        }
        normalize_rows_to_schema(table_catalog);
        if table_catalog.indexes.iter().any(|index| index.btree.is_none()) {
            rebuild_table_indexes(table_catalog)?;
        }
        Ok(())
    }

    fn materialize_table(&self, database: &str, table: &str) -> Result<TableCatalog, CatalogError> {
        let database_catalog = self
            .databases
            .get(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table_catalog = database_catalog
            .tables
            .get(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;
        let mut result = table_catalog.clone();
        if !result.rows_loaded {
            if let Some(path) = result.heap_path.clone() {
                if Path::new(&path).exists() {
                    result.rows = Self::load_rows_from_heap_path(&path)?;
                }
            }
            result.rows_loaded = true;
        }
        normalize_rows_to_schema(&mut result);
        if result.indexes.iter().any(|index| index.btree.is_none()) {
            rebuild_table_indexes(&mut result)?;
        }
        Ok(result)
    }

    pub fn ensure_builtin_databases(&mut self) -> bool {
        let mut changed = false;
        for name in ["system", "default", "information_schema", "performance_schema"] {
            changed |= self.create_database(name);
        }
        changed
    }

    pub fn repair_row_metadata(&mut self) -> bool {
        let mut changed = false;
        for database in self.databases.values_mut() {
            for table in database.tables.values_mut() {
                let mut next_row_id = 1_u64;
                for row in &mut table.rows {
                    if row.row_id == 0 {
                        row.row_id = next_row_id;
                        changed = true;
                    }
                    next_row_id = next_row_id.max(row.row_id.saturating_add(1));
                }
                if table.next_row_id < next_row_id {
                    table.next_row_id = next_row_id;
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn retain_visible_rows(&mut self, transaction_id: u64) {
        for database in self.databases.values_mut() {
            for table in database.tables.values_mut() {
                table.rows.retain(|row| row.is_visible_at(transaction_id));
                for row in &mut table.rows {
                    row.deleted_transaction_id = None;
                }
            }
        }
    }

    pub fn prune_row_versions(&mut self, prune_horizon_transaction_id: u64) -> usize {
        let mut removed = 0_usize;
        for database in self.databases.values_mut() {
            for table in database.tables.values_mut() {
                let before = table.rows.len();
                table.rows.retain(|row| {
                    row.deleted_transaction_id
                        .is_none_or(|deleted_transaction_id| {
                            deleted_transaction_id > prune_horizon_transaction_id
                        })
                });
                removed += before.saturating_sub(table.rows.len());
            }
        }
        removed
    }

    pub fn create_database(&mut self, name: &str) -> bool {
        if self.databases.contains_key(name) {
            return false;
        }

        self.databases.insert(
            name.to_string(),
            DatabaseCatalog {
                name: name.to_string(),
                tables: BTreeMap::new(),
                procedures: BTreeMap::new(),
                triggers: BTreeMap::new(),
                events: BTreeMap::new(),
                views: BTreeMap::new(),
            },
        );
        true
    }

    pub fn drop_database(&mut self, name: &str) -> Result<(), CatalogError> {
        if is_builtin_database(name) {
            return Err(CatalogError::InvalidAlter(format!(
                "Cannot drop protected database '{}'",
                name
            )));
        }

        self.databases
            .remove(name)
            .map(|_| ())
            .ok_or_else(|| CatalogError::DatabaseNotFound(name.to_string()))
    }

    pub fn list_databases(&self) -> Vec<&str> {
        self.databases.keys().map(String::as_str).collect()
    }

    pub fn list_databases_owned(&self) -> Vec<String> {
        self.databases.keys().cloned().collect()
    }

    /// Returns an iterator over `(database_name, database_catalog)` pairs.
    pub fn database_entries(&self) -> impl Iterator<Item = (&str, &DatabaseCatalog)> {
        self.databases.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Returns table names for a database, or empty vec if database doesn't exist.
    pub fn list_table_names(&self, database: &str) -> Option<Vec<&str>> {
        self.databases
            .get(database)
            .map(|db| db.tables.keys().map(String::as_str).collect())
    }

    /// Replace all rows of an existing table.  Used by `DataStore` to load rows from
    /// binary data files into the in-memory catalog during bootstrap.
    pub fn replace_table_rows(&mut self, database: &str, table: &str, rows: Vec<Row>) {
        if let Some(db) = self.databases.get_mut(database) {
            if let Some(tbl) = db.tables.get_mut(table) {
                // Adjust `next_row_id` to avoid collisions.
                let max_row_id = rows.iter().map(|r| r.row_id).max().unwrap_or(0);
                if max_row_id >= tbl.next_row_id {
                    tbl.next_row_id = max_row_id + 1;
                }
                tbl.rows = rows;
                tbl.rows_loaded = true;
                let _ = rebuild_table_indexes(tbl);
            }
        }
    }

    pub fn database_exists(&self, name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        self.databases.contains_key(&lower)
    }

    pub fn create_user(
        &mut self,
        username: &str,
        password: &str,
        superuser: bool,
    ) -> Result<(), CatalogError> {
        self.create_user_with_verifier(
            username,
            &normalize_mysql_native_password_verifier(password),
            superuser,
        )
    }

    pub fn create_user_with_verifier(
        &mut self,
        username: &str,
        password_verifier: &str,
        superuser: bool,
    ) -> Result<(), CatalogError> {
        let key = normalize_user_key(username);
        if self.users.contains_key(&key) {
            return Err(CatalogError::UserExists(username.to_string()));
        }

        self.users.insert(
            key,
            UserCatalog {
                username: username.to_string(),
                password_verifier: normalize_mysql_native_password_verifier(password_verifier),
                superuser,
                grants: vec![],
            },
        );
        Ok(())
    }

    pub fn user_exists(&self, username: &str) -> bool {
        self.users.contains_key(&normalize_user_key(username))
    }

    pub fn get_user(&self, username: &str) -> Result<UserCatalog, CatalogError> {
        self.users
            .get(&normalize_user_key(username))
            .cloned()
            .ok_or_else(|| CatalogError::UserNotFound(username.to_string()))
    }

    pub fn list_users_owned(&self) -> Vec<UserCatalog> {
        self.users.values().cloned().collect()
    }

    pub fn alter_user_password(
        &mut self,
        username: &str,
        password: &str,
    ) -> Result<(), CatalogError> {
        self.alter_user_password_verifier(
            username,
            &normalize_mysql_native_password_verifier(password),
        )
    }

    pub fn alter_user_password_verifier(
        &mut self,
        username: &str,
        password_verifier: &str,
    ) -> Result<(), CatalogError> {
        let user = self
            .users
            .get_mut(&normalize_user_key(username))
            .ok_or_else(|| CatalogError::UserNotFound(username.to_string()))?;
        user.password_verifier = normalize_mysql_native_password_verifier(password_verifier);
        Ok(())
    }

    pub fn drop_user(&mut self, username: &str) -> Result<(), CatalogError> {
        self.users
            .remove(&normalize_user_key(username))
            .map(|_| ())
            .ok_or_else(|| CatalogError::UserNotFound(username.to_string()))
    }

    pub fn superuser_count(&self) -> usize {
        self.users.values().filter(|user| user.superuser).count()
    }

    pub fn upgrade_password_verifiers(&mut self) -> bool {
        let mut changed = false;
        for user in self.users.values_mut() {
            let normalized = normalize_mysql_native_password_verifier(&user.password_verifier);
            if normalized != user.password_verifier {
                user.password_verifier = normalized;
                changed = true;
            }
        }
        changed
    }

    pub fn grant_privilege(
        &mut self,
        username: &str,
        privilege: Privilege,
        database: Option<String>,
        table: Option<String>,
    ) -> Result<(), CatalogError> {
        let user = self
            .users
            .get_mut(&normalize_user_key(username))
            .ok_or_else(|| CatalogError::UserNotFound(username.to_string()))?;
        let grant = PrivilegeGrant {
            privilege,
            database,
            table,
        };
        if !user.grants.contains(&grant) {
            user.grants.push(grant);
        }
        Ok(())
    }

    pub fn revoke_privilege(
        &mut self,
        username: &str,
        privilege: Privilege,
        database: Option<String>,
        table: Option<String>,
    ) -> Result<(), CatalogError> {
        let user = self
            .users
            .get_mut(&normalize_user_key(username))
            .ok_or_else(|| CatalogError::UserNotFound(username.to_string()))?;
        let grant = PrivilegeGrant {
            privilege,
            database,
            table,
        };
        user.grants.retain(|g| g != &grant);
        Ok(())
    }

    pub fn has_privilege(
        &self,
        username: &str,
        privilege: Privilege,
        database: Option<&str>,
        table: Option<&str>,
    ) -> bool {
        let Some(user) = self.users.get(&normalize_user_key(username)) else {
            return false;
        };
        if user.superuser {
            return true;
        }
        user.grants.iter().any(|grant| {
            let priv_match = grant.privilege == Privilege::All || grant.privilege == privilege;
            let db_match = grant.database.is_none()
                || grant
                    .database
                    .as_deref()
                    .zip(database)
                    .is_some_and(|(g, d)| g.eq_ignore_ascii_case(d));
            let tbl_match = grant.table.is_none()
                || grant
                    .table
                    .as_deref()
                    .zip(table)
                    .is_some_and(|(g, t)| g.eq_ignore_ascii_case(t));
            priv_match && db_match && tbl_match
        })
    }

    pub fn create_table(
        &mut self,
        database: &str,
        table: &str,
        columns: Vec<ColumnCatalog>,
    ) -> Result<(), CatalogError> {
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;

        if database.tables.contains_key(table) {
            return Err(CatalogError::TableExists(table.to_string()));
        }

        let now = now_mysql_timestamp();
        database.tables.insert(
            table.to_string(),
            TableCatalog {
                name: table.to_string(),
                columns,
                indexes: Vec::new(),
                next_row_id: default_next_row_id(),
                rows: Vec::new(),
                rows_loaded: true,
                heap_path: self
                    .data_dir
                    .as_ref()
                    .map(|data_dir| Path::new(data_dir).join(format!("{}.{}.heap", database.name, table)).to_string_lossy().to_string()),
                partition_spec: None,
                comment: None,
                created_at: Some(now.clone()),
                updated_at: Some(now),
            },
        );
        Ok(())
    }

    /// Update the `updated_at` timestamp on a table to the current time.
    pub fn touch_table(&mut self, database: &str, table: &str) {
        if let Some(db) = self.databases.get_mut(database) {
            if let Some(tbl) = db.tables.get_mut(table) {
                tbl.updated_at = Some(now_mysql_timestamp());
            }
        }
    }

    pub fn set_partition_spec(
        &mut self,
        database: &str,
        table: &str,
        spec: partition::PartitionSpec,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let tbl = db
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;
        tbl.partition_spec = Some(spec);
        Ok(())
    }

    pub fn set_table_comment(
        &mut self,
        database: &str,
        table: &str,
        comment: &str,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let tbl = db
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;
        tbl.comment = Some(comment.to_string());
        Ok(())
    }

    pub fn drop_table(&mut self, database: &str, table: &str) -> Result<(), CatalogError> {
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;

        database
            .tables
            .remove(table)
            .map(|_| ())
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))
    }

    pub fn restore_table(
        &mut self,
        database: &str,
        table: &str,
        table_catalog: TableCatalog,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        db.tables.insert(table.to_string(), table_catalog);
        Ok(())
    }

    pub fn restore_column(
        &mut self,
        database: &str,
        table: &str,
        column: ColumnCatalog,
        ordinal: usize,
        values: &[Option<String>],
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let tc = db
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;
        let insert_pos = ordinal.min(tc.columns.len());
        tc.columns.insert(insert_pos, column);
        for (i, row) in tc.rows.iter_mut().enumerate() {
            let val = values.get(i).cloned().flatten().unwrap_or_default();
            let pos = insert_pos.min(row.values.len());
            row.values.insert(pos, val);
        }
        Ok(())
    }

    pub fn delete_row_by_id(
        &mut self,
        database: &str,
        table: &str,
        row_id: u64,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let tc = db
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;
        tc.rows.retain(|r| r.row_id != row_id);
        for index in &mut tc.indexes {
            for entries in index.entries.values_mut() {
                entries.retain(|id| *id != row_id);
            }
            index.btree = None; // invalidate btree; rebuilt on next access
        }
        Ok(())
    }

    pub fn push_raw_row(
        &mut self,
        database: &str,
        table: &str,
        row: Row,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let tc = db
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;
        if row.row_id >= tc.next_row_id {
            tc.next_row_id = row.row_id + 1;
        }
        tc.rows.push(row);
        Ok(())
    }

    pub fn replace_rows(
        &mut self,
        database: &str,
        table: &str,
        rows: Vec<Row>,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let tc = db
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;
        tc.rows = rows;
        Ok(())
    }

    pub fn restore_modified_column(
        &mut self,
        database: &str,
        table: &str,
        old_name: &str,
        old_column: ColumnCatalog,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let tc = db
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;
        if let Some(col) = tc.columns.iter_mut().find(|c| c.name.eq_ignore_ascii_case(old_name)) {
            *col = old_column;
        }
        Ok(())
    }

    pub fn restore_index(
        &mut self,
        database: &str,
        table: &str,
        index: IndexCatalog,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let tc = db
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;
        tc.indexes.push(index);
        Ok(())
    }

    pub fn truncate_table(&mut self, database: &str, table: &str) -> Result<(), CatalogError> {
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        table.rows.clear();
        table.rows_loaded = true;
        table.next_row_id = default_next_row_id();
        for index in &mut table.indexes {
            index.entries.clear();
            index.btree = None;
        }
        Ok(())
    }

    pub fn rename_table(
        &mut self,
        database: &str,
        table: &str,
        new_database: &str,
        new_table: &str,
    ) -> Result<(), CatalogError> {
        if database.eq_ignore_ascii_case(new_database) && table.eq_ignore_ascii_case(new_table) {
            return Ok(());
        }

        if !self.databases.contains_key(new_database) {
            return Err(CatalogError::DatabaseNotFound(new_database.to_string()));
        }
        if self
            .databases
            .get(new_database)
            .is_some_and(|database_catalog| database_catalog.tables.contains_key(new_table))
        {
            return Err(CatalogError::TableExists(new_table.to_string()));
        }

        let mut table_catalog = {
            let source_database = self
                .databases
                .get_mut(database)
                .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
            source_database
                .tables
                .remove(table)
                .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?
        };
        table_catalog.name = new_table.to_string();
        table_catalog.heap_path = self
            .data_dir
            .as_ref()
            .map(|data_dir| Path::new(data_dir).join(format!("{}.{}.heap", new_database, new_table)).to_string_lossy().to_string());
        self.databases
            .get_mut(new_database)
            .expect("target database existence checked above")
            .tables
            .insert(new_table.to_string(), table_catalog);
        Ok(())
    }

    pub fn add_column(
        &mut self,
        database: &str,
        table: &str,
        mut column: ColumnCatalog,
        default_value: Option<String>,
    ) -> Result<(), CatalogError> {
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        if table
            .columns
            .iter()
            .any(|existing| existing.name.eq_ignore_ascii_case(&column.name))
        {
            return Err(CatalogError::ColumnExists(column.name));
        }

        if !table.rows.is_empty() && default_value.is_none() {
            return Err(CatalogError::InvalidAlter(
                "Cannot add a column to a non-empty table without DEFAULT".to_string(),
            ));
        }

        let original_columns = table.columns.clone();
        let original_indexes = table.indexes.clone();
        if column.default_value.is_none() {
            column.default_value = default_value;
        }
        table.columns.push(column);
        // Instant DDL: rows are NOT modified here.  Reading code normalizes
        // short rows by padding with the column default at read time.
        // Index rebuild only touches metadata (no new column data in entries).
        if let Err(error) = rebuild_table_indexes(table) {
            table.columns = original_columns;
            table.indexes = original_indexes;
            return Err(error);
        }
        Ok(())
    }

    pub fn drop_column(
        &mut self,
        database: &str,
        table: &str,
        column_name: &str,
    ) -> Result<(), CatalogError> {
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        let Some(column_index) = table
            .columns
            .iter()
            .position(|column| column.name.eq_ignore_ascii_case(column_name))
        else {
            return Err(CatalogError::ColumnNotFound(column_name.to_string()));
        };

        if table.columns.len() <= 1 {
            return Err(CatalogError::InvalidAlter(
                "Cannot drop the last column from a table".to_string(),
            ));
        }
        if let Some(index) = table.indexes.iter().find(|index| {
            index.columns
                .iter()
                .any(|index_column| index_column.eq_ignore_ascii_case(column_name))
        }) {
            return Err(CatalogError::InvalidAlter(format!(
                "Cannot drop column '{}' because index '{}' depends on it",
                column_name, index.name
            )));
        }

        let original_columns = table.columns.clone();
        let original_rows = table.rows.clone();
        let original_indexes = table.indexes.clone();
        table.columns.remove(column_index);
        for row in &mut table.rows {
            if column_index < row.values.len() {
                row.values.remove(column_index);
            }
        }
        if let Err(error) = rebuild_table_indexes(table) {
            table.columns = original_columns;
            table.rows = original_rows;
            table.indexes = original_indexes;
            return Err(error);
        }
        Ok(())
    }

    pub fn rename_column(
        &mut self,
        database: &str,
        table: &str,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), CatalogError> {
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        let Some(column_index) = table
            .columns
            .iter()
            .position(|column| column.name.eq_ignore_ascii_case(old_name))
        else {
            return Err(CatalogError::ColumnNotFound(old_name.to_string()));
        };

        if table
            .columns
            .iter()
            .enumerate()
            .any(|(index, column)| index != column_index && column.name.eq_ignore_ascii_case(new_name))
        {
            return Err(CatalogError::ColumnExists(new_name.to_string()));
        }

        let original_columns = table.columns.clone();
        let original_indexes = table.indexes.clone();
        table.columns[column_index].name = new_name.to_string();
        for index in &mut table.indexes {
            for index_column in &mut index.columns {
                if index_column.eq_ignore_ascii_case(old_name) {
                    *index_column = new_name.to_string();
                }
            }
        }
        if let Err(error) = rebuild_table_indexes(table) {
            table.columns = original_columns;
            table.indexes = original_indexes;
            return Err(error);
        }
        Ok(())
    }

    pub fn modify_column(
        &mut self,
        database: &str,
        table: &str,
        old_name: &str,
        column: ColumnCatalog,
    ) -> Result<(), CatalogError> {
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        let Some(column_index) = table
            .columns
            .iter()
            .position(|candidate| candidate.name.eq_ignore_ascii_case(old_name))
        else {
            return Err(CatalogError::ColumnNotFound(old_name.to_string()));
        };

        if table.columns.iter().enumerate().any(|(index, candidate)| {
            index != column_index && candidate.name.eq_ignore_ascii_case(&column.name)
        }) {
            return Err(CatalogError::ColumnExists(column.name));
        }

        let renamed = !table.columns[column_index]
            .name
            .eq_ignore_ascii_case(&column.name);
        let original_columns = table.columns.clone();
        let original_indexes = table.indexes.clone();
        table.columns[column_index] = column.clone();
        if renamed {
            for index in &mut table.indexes {
                for index_column in &mut index.columns {
                    if index_column.eq_ignore_ascii_case(old_name) {
                        *index_column = column.name.clone();
                    }
                }
            }
        }
        if let Err(error) = rebuild_table_indexes(table) {
            table.columns = original_columns;
            table.indexes = original_indexes;
            return Err(error);
        }
        Ok(())
    }

    /// Move a column to a new position within the table.
    /// If `first` is true, move to position 0.
    /// If `after_column` is Some, move after the named column.
    pub fn reorder_column(
        &mut self,
        database: &str,
        table: &str,
        column_name: &str,
        first: bool,
        after_column: Option<&str>,
    ) -> Result<(), CatalogError> {
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        let num_cols = table.columns.len();

        let Some(current_pos) = table
            .columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(column_name))
        else {
            return Err(CatalogError::ColumnNotFound(column_name.to_string()));
        };

        // Compute target position (using column list with the target column temporarily removed)
        let col = table.columns.remove(current_pos);
        let new_pos = if first {
            0
        } else if let Some(after) = after_column {
            let after_pos = table
                .columns
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(after))
                .ok_or_else(|| {
                    table.columns.insert(current_pos, col.clone());
                    CatalogError::ColumnNotFound(after.to_string())
                })?;
            after_pos + 1
        } else {
            table.columns.insert(current_pos, col);
            return Ok(());
        };
        // Put column back for now so we can pad rows correctly
        table.columns.insert(current_pos, col);

        if current_pos == new_pos {
            return Ok(());
        }

        // Materialize any instant-DDL rows (pad short rows to full column count)
        // using the CURRENT (pre-reorder) column order for correct defaults.
        for row in &mut table.rows {
            while row.values.len() < num_cols {
                let pad_idx = row.values.len();
                let default = table.columns.get(pad_idx)
                    .and_then(|c| c.default_value.clone())
                    .unwrap_or_default();
                row.values.push(default);
            }
        }

        // Now reorder column definition
        let col = table.columns.remove(current_pos);
        table.columns.insert(new_pos, col);

        // Reorder row values to match
        for row in &mut table.rows {
            let val = row.values.remove(current_pos);
            let insert_pos = new_pos.min(row.values.len());
            row.values.insert(insert_pos, val);
        }

        Ok(())
    }

    pub fn set_column_default(
        &mut self,
        database: &str,
        table: &str,
        column_name: &str,
        default_value: Option<String>,
    ) -> Result<(), CatalogError> {
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        let Some(column) = table
            .columns
            .iter_mut()
            .find(|candidate| candidate.name.eq_ignore_ascii_case(column_name))
        else {
            return Err(CatalogError::ColumnNotFound(column_name.to_string()));
        };

        column.default_value = default_value;
        Ok(())
    }

    pub fn list_tables_owned(&self, database: &str) -> Result<Vec<String>, CatalogError> {
        let database = self
            .databases
            .get(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        Ok(database.tables.keys().cloned().collect())
    }

    pub fn table_exists(&self, database: &str, table: &str) -> Result<bool, CatalogError> {
        let database = self
            .databases
            .get(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        Ok(database.tables.contains_key(table))
    }

    pub fn insert_row(
        &mut self,
        database: &str,
        table: &str,
        values: Vec<String>,
    ) -> Result<(), CatalogError> {
        self.insert_row_versioned(database, table, values, 0)
    }

    pub fn insert_row_versioned(
        &mut self,
        database: &str,
        table: &str,
        values: Vec<String>,
        transaction_id: u64,
    ) -> Result<(), CatalogError> {
        self.ensure_table_rows_loaded_mut(database, table)?;
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        if table.columns.len() != values.len() {
            return Err(CatalogError::ColumnCountMismatch {
                expected: table.columns.len(),
                actual: values.len(),
            });
        }

        let previous_indexes = table.indexes.clone();
        let row_id = table.next_row_id;
        table.next_row_id = table.next_row_id.saturating_add(1);
        table.rows
            .push(Row::new(row_id, values, transaction_id, None));
        if let Err(error) = rebuild_table_indexes(table) {
            table.rows.pop();
            table.next_row_id = row_id;
            table.indexes = previous_indexes;
            return Err(error);
        }

        Ok(())
    }

    pub fn get_table(
        &self,
        database: &str,
        table: &str,
    ) -> Result<TableCatalog, CatalogError> {
        self.materialize_table(database, table)
    }

    pub fn row_version_chain(
        &self,
        database: &str,
        table: &str,
        row_id: u64,
    ) -> Result<Option<Vec<Row>>, CatalogError> {
        let table = self.get_table(database, table)?;
        let rows_by_id = table
            .rows
            .iter()
            .cloned()
            .map(|row| (row.row_id, row))
            .collect::<BTreeMap<_, _>>();
        let mut current_row_id = row_id;
        let mut visited = BTreeSet::new();
        let mut chain = Vec::new();

        loop {
            if !visited.insert(current_row_id) {
                break;
            }
            let Some(row) = rows_by_id.get(&current_row_id).cloned() else {
                break;
            };
            current_row_id = match row.previous_version_row_id {
                Some(previous_row_id) => previous_row_id,
                None => {
                    chain.push(row);
                    break;
                }
            };
            chain.push(row);
        }

        if chain.is_empty() {
            Ok(None)
        } else {
            Ok(Some(chain))
        }
    }

    pub fn create_index(
        &mut self,
        database: &str,
        table: &str,
        index_name: &str,
        columns: Vec<String>,
        unique: bool,
    ) -> Result<(), CatalogError> {
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        if table
            .indexes
            .iter()
            .any(|index| index.name.eq_ignore_ascii_case(index_name))
        {
            return Err(CatalogError::IndexExists(index_name.to_string()));
        }

        let previous_indexes = table.indexes.clone();
        table.indexes.push(IndexCatalog {
            name: index_name.to_string(),
            columns,
            unique,
            entries: BTreeMap::new(),
            btree: None,
        });
        if let Err(error) = rebuild_table_indexes(table) {
            table.indexes = previous_indexes;
            return Err(error);
        }
        Ok(())
    }

    pub fn drop_index(
        &mut self,
        database: &str,
        table: &str,
        index_name: &str,
    ) -> Result<(), CatalogError> {
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        let Some(index_position) = table
            .indexes
            .iter()
            .position(|index| index.name.eq_ignore_ascii_case(index_name))
        else {
            return Err(CatalogError::IndexNotFound(index_name.to_string()));
        };

        table.indexes.remove(index_position);
        Ok(())
    }

    pub fn scan_rows(
        &self,
        database: &str,
        table: &str,
        predicate: Option<&RowPredicate>,
    ) -> Result<TableCatalog, CatalogError> {
        Ok(self.scan_rows_with_access_path(database, table, predicate)?.table)
    }

    pub fn scan_rows_with_access_path(
        &self,
        database: &str,
        table: &str,
        predicate: Option<&RowPredicate>,
    ) -> Result<TableScan, CatalogError> {
        let predicates = predicate.cloned().map(|predicate| vec![predicate]).unwrap_or_default();
        self.scan_rows_with_predicates(database, table, &predicates)
    }

    pub fn scan_rows_with_predicates(
        &self,
        database: &str,
        table: &str,
        predicates: &[RowPredicate],
    ) -> Result<TableScan, CatalogError> {
        self.scan_rows_with_predicates_and_required_columns(database, table, predicates, &[])
    }

    pub fn scan_rows_with_predicates_and_required_columns(
        &self,
        database: &str,
        table: &str,
        predicates: &[RowPredicate],
        required_columns: &[String],
    ) -> Result<TableScan, CatalogError> {
        let mut table = self.get_table(database, table)?;
        let mut using_index_only = false;
        let access_path = if let Some(candidate) = choose_best_index_access(&table, predicates)? {
            if !required_columns.is_empty()
                && index_covers_columns(&candidate.index_columns, required_columns)
            {
                let projected_columns = required_columns
                    .iter()
                    .map(|column_name| {
                        table
                            .columns
                            .iter()
                            .find(|column| column.name.eq_ignore_ascii_case(column_name))
                            .cloned()
                            .ok_or_else(|| CatalogError::ColumnNotFound(column_name.clone()))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                table.rows = candidate
                    .key_rows
                    .iter()
                    .map(|key_row| Row::new(
                        key_row.row_id,
                        project_covering_key_values(
                            &candidate.index_columns,
                            &key_row.key_values,
                            required_columns,
                        ),
                        0,
                        None,
                    ))
                    .collect();
                table.columns = projected_columns;
                using_index_only = true;
            } else {
                let original_rows = table
                    .rows
                    .iter()
                    .cloned()
                    .map(|row| (row.row_id, row))
                    .collect::<BTreeMap<_, _>>();
                table.rows = candidate
                    .key_rows
                    .into_iter()
                    .filter_map(|key_row| original_rows.get(&key_row.row_id).cloned())
                    .collect();
            }
            candidate.access_path
        } else {
            // Page-native full scan: read directly from heap file page-by-page
            // with per-page predicate filtering instead of materializing all rows first.
            if let Some(ref heap_path) = table.heap_path {
                if Path::new(heap_path).exists() && !table.rows_loaded {
                    let resolved_predicates = if !predicates.is_empty() {
                        predicates
                            .iter()
                            .map(|predicate| resolve_predicate(&table, predicate))
                            .collect::<Result<Vec<_>, CatalogError>>()?
                    } else {
                        Vec::new()
                    };

                    let mut heap = TableHeap::open(heap_path, 64)
                        .map_err(|e| CatalogError::InvalidAlter(format!("heap open: {e}")))?;
                    let page_count = heap.page_count()
                        .map_err(|e| CatalogError::InvalidAlter(format!("heap page_count: {e}")))?;
                    let mut filtered_rows = Vec::new();
                    for page_id in 0..page_count {
                        let page_rows = heap.read_all_rows_in_page(page_id)
                            .map_err(|e| CatalogError::InvalidAlter(format!("heap read page {page_id}: {e}")))?;
                        for row in page_rows {
                            if !row.is_live() {
                                continue;
                            }
                            if !resolved_predicates.is_empty() && !row_matches_all(&row, &resolved_predicates) {
                                continue;
                            }
                            filtered_rows.push(row);
                        }
                    }
                    table.rows = filtered_rows;
                    normalize_rows_to_schema(&mut table);

                    return Ok(TableScan {
                        table,
                        access_path: AccessPath::FullScan,
                        using_index_only: false,
                    });
                }
            }
            AccessPath::FullScan
        };

        if !predicates.is_empty() {
            let resolved_predicates = predicates
                .iter()
                .map(|predicate| resolve_predicate(&table, predicate))
                .collect::<Result<Vec<_>, CatalogError>>()?;
            table
                .rows
                .retain(|row| row.is_live() && row_matches_all(row, &resolved_predicates));
        } else {
            table.rows.retain(Row::is_live);
        }

        Ok(TableScan {
            table,
            access_path,
            using_index_only,
        })
    }

    pub fn update_rows(
        &mut self,
        database: &str,
        table: &str,
        updates: &[RowUpdate],
        predicates: &[RowPredicate],
    ) -> Result<usize, CatalogError> {
        self.update_rows_versioned(database, table, updates, predicates, 0)
    }

    pub fn update_rows_versioned(
        &mut self,
        database: &str,
        table: &str,
        updates: &[RowUpdate],
        predicates: &[RowPredicate],
        transaction_id: u64,
    ) -> Result<usize, CatalogError> {
        self.update_rows_versioned_limited(database, table, updates, predicates, None, transaction_id)
    }

    pub fn update_rows_versioned_limited(
        &mut self,
        database: &str,
        table: &str,
        updates: &[RowUpdate],
        predicates: &[RowPredicate],
        limit: Option<usize>,
        transaction_id: u64,
    ) -> Result<usize, CatalogError> {
        self.ensure_table_rows_loaded_mut(database, table)?;
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        normalize_rows_to_schema(table);

        let resolved_predicates = predicates
            .iter()
            .map(|predicate| resolve_predicate(table, predicate))
            .collect::<Result<Vec<_>, CatalogError>>()?;
        let updates = updates
            .iter()
            .map(|update| {
                Ok(ResolvedUpdate {
                    index: find_column_index(table, &update.column)?,
                    value: update.value.clone(),
                })
            })
            .collect::<Result<Vec<_>, CatalogError>>()?;

        let matching_indexes = table
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                (row.is_live() && row_matches_all(row, &resolved_predicates)).then_some(index)
            })
            .take(limit.unwrap_or(usize::MAX))
            .collect::<Vec<_>>();
        if matching_indexes.is_empty() {
            return Ok(0);
        }

        // Save only the rows we will modify (not the entire table) for rollback.
        let saved_next_row_id = table.next_row_id;
        let saved_rows: Vec<(usize, Row)> = matching_indexes
            .iter()
            .map(|&i| (i, table.rows[i].clone()))
            .collect();
        // Clone columns here for use in expression evaluation (so we can mutate rows)
        let table_columns = table.columns.clone();

        let mut new_rows = Vec::with_capacity(matching_indexes.len());
        for row_index in &matching_indexes {
            let row = &mut table.rows[*row_index];
            let mut next_values = row.values.clone();
            for update in &updates {
                next_values[update.index] = evaluate_assignment_expr(
                    &update.value,
                    &table_columns,
                    &next_values,
                );
            }
            row.deleted_transaction_id = Some(transaction_id);
            let new_row_id = table.next_row_id;
            table.next_row_id = table.next_row_id.saturating_add(1);
            new_rows.push(Row::new(
                new_row_id,
                next_values,
                transaction_id,
                Some(row.row_id),
            ));
        }
        let affected = matching_indexes.len();
        table.rows.extend(new_rows);

        if let Err(error) = rebuild_table_indexes(table) {
            // Rollback: restore only the modified rows and remove appended new rows.
            let new_len = table.rows.len() - affected;
            table.rows.truncate(new_len);
            for (idx, row) in saved_rows {
                table.rows[idx] = row;
            }
            table.next_row_id = saved_next_row_id;
            let _ = rebuild_table_indexes(table);
            return Err(error);
        }

        Ok(affected)
    }

    pub fn delete_rows(
        &mut self,
        database: &str,
        table: &str,
        predicates: &[RowPredicate],
    ) -> Result<usize, CatalogError> {
        self.delete_rows_versioned(database, table, predicates, 0)
    }

    pub fn delete_rows_versioned(
        &mut self,
        database: &str,
        table: &str,
        predicates: &[RowPredicate],
        transaction_id: u64,
    ) -> Result<usize, CatalogError> {
        self.delete_rows_versioned_limited(database, table, predicates, None, transaction_id)
    }

    pub fn delete_rows_versioned_limited(
        &mut self,
        database: &str,
        table: &str,
        predicates: &[RowPredicate],
        limit: Option<usize>,
        transaction_id: u64,
    ) -> Result<usize, CatalogError> {
        self.ensure_table_rows_loaded_mut(database, table)?;
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        normalize_rows_to_schema(table);

        let resolved_predicates = predicates
            .iter()
            .map(|predicate| resolve_predicate(table, predicate))
            .collect::<Result<Vec<_>, CatalogError>>()?;

        // Track indices of deleted rows for lightweight rollback.
        let mut deleted_indices = Vec::new();
        let max = limit.unwrap_or(usize::MAX);
        for (i, row) in table.rows.iter_mut().enumerate() {
            if deleted_indices.len() >= max {
                break;
            }
            if row.is_live() && row_matches_all(row, &resolved_predicates) {
                row.deleted_transaction_id = Some(transaction_id);
                deleted_indices.push(i);
            }
        }
        let affected = deleted_indices.len();
        if affected == 0 {
            return Ok(0);
        }
        if let Err(error) = rebuild_table_indexes(table) {
            // Rollback: restore only the deleted rows' transaction IDs.
            for idx in &deleted_indices {
                table.rows[*idx].deleted_transaction_id = None;
            }
            let _ = rebuild_table_indexes(table);
            return Err(error);
        }
        Ok(affected)
    }

    /// Delete a single row by its internal `row_id` with MVCC versioning. Returns 1 if deleted, 0 if not found.
    pub fn delete_row_by_id_versioned(
        &mut self,
        database: &str,
        table: &str,
        row_id: u64,
        transaction_id: u64,
    ) -> Result<usize, CatalogError> {
        self.ensure_table_rows_loaded_mut(database, table)?;
        let database = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let table = database
            .tables
            .get_mut(table)
            .ok_or_else(|| CatalogError::TableNotFound(table.to_string()))?;

        let Some(row) = table.rows.iter_mut().find(|r| r.row_id == row_id && r.is_live()) else {
            return Ok(0);
        };
        row.deleted_transaction_id = Some(transaction_id);
        let _ = rebuild_table_indexes(table);
        Ok(1)
    }

    pub fn index_min_max(
        &self,
        database: &str,
        table: &str,
        predicates: &[RowPredicate],
        column: &str,
        min_mode: bool,
    ) -> Result<Option<IndexExtremum>, CatalogError> {
        let table = self.get_table(database, table)?;
        let mut best_candidate = None;

        for index in &table.indexes {
            let Some(candidate) =
                build_index_extremum_candidate(&table, index, predicates, column, min_mode)?
            else {
                continue;
            };
            let replace = best_candidate.as_ref().is_none_or(|current: &IndexExtremumCandidate| {
                candidate.score > current.score
            });
            if replace {
                best_candidate = Some(candidate);
            }
        }

        Ok(best_candidate.map(|candidate| IndexExtremum {
            index_name: candidate.index_name,
            value: candidate.value,
        }))
    }

    pub fn index_count(
        &self,
        database: &str,
        table: &str,
        predicates: &[RowPredicate],
        column: Option<&str>,
    ) -> Result<Option<IndexCount>, CatalogError> {
        let table = self.get_table(database, table)?;
        let mut best_candidate = None;

        for index in &table.indexes {
            let Some(candidate) = build_index_count_candidate(&table, index, predicates, column)?
            else {
                continue;
            };
            let replace = best_candidate.as_ref().is_none_or(|current: &IndexCountCandidate| {
                candidate.score > current.score
            });
            if replace {
                best_candidate = Some(candidate);
            }
        }

        Ok(best_candidate.map(|candidate| IndexCount {
            index_name: candidate.index_name,
            count: candidate.count,
        }))
    }

    pub fn validate_table(&self, database: &str, table: &str) -> Result<(), CatalogError> {
        let original = self.get_table(database, table)?;
        let mut rebuilt = original.clone();
        rebuild_table_indexes(&mut rebuilt)?;
        if rebuilt.indexes != original.indexes {
            return Err(CatalogError::InvalidAlter(format!(
                "Table '{}.{}' index entries are inconsistent with table rows",
                database, table
            )));
        }
        Ok(())
    }

    pub fn find_unique_conflict(
        &self,
        database: &str,
        table: &str,
        values: &[String],
    ) -> Result<Option<UniqueConflict>, CatalogError> {
        let table = self.get_table(database, table)?;
        if table.columns.len() != values.len() {
            return Err(CatalogError::ColumnCountMismatch {
                expected: table.columns.len(),
                actual: values.len(),
            });
        }

        let rows_by_id = table
            .rows
            .iter()
            .filter(|row| row.is_live())
            .cloned()
            .map(|row| (row.row_id, row))
            .collect::<BTreeMap<_, _>>();

        for index in &table.indexes {
            if !index.unique {
                continue;
            }
            let column_indexes = index
                .columns
                .iter()
                .map(|column| find_column_index(&table, column))
                .collect::<Result<Vec<_>, CatalogError>>()?;
            if index_key_has_nullable_null(&table, &column_indexes, values) {
                continue;
            }
            let key = encode_index_values(
                column_indexes
                    .iter()
                    .filter_map(|column_index| values.get(*column_index).map(String::as_str)),
            );
            let Some(row_id) = index.entries.get(&key).and_then(|row_ids| row_ids.first()).copied() else {
                continue;
            };
            let Some(row) = rows_by_id.get(&row_id).cloned() else {
                continue;
            };
            let predicates = index
                .columns
                .iter()
                .zip(column_indexes.iter())
                .map(|(column_name, column_index)| RowPredicate {
                    column: column_name.clone(),
                    operator: PredicateOperator::Eq,
                    value: values[*column_index].clone(),
                })
                .collect::<Vec<_>>();
            return Ok(Some(UniqueConflict {
                index_name: index.name.clone(),
                row,
                predicates,
            }));
        }

        Ok(None)
    }

    // -----------------------------------------------------------------------
    // Stored procedure / function methods
    // -----------------------------------------------------------------------

    pub fn create_procedure(
        &mut self,
        database: &str,
        proc: ProcedureCatalog,
        or_replace: bool,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        if db.procedures.contains_key(&proc.name) {
            if or_replace {
                db.procedures.insert(proc.name.clone(), proc);
                return Ok(());
            }
            return Err(CatalogError::ProcedureExists(proc.name));
        }
        db.procedures.insert(proc.name.clone(), proc);
        Ok(())
    }

    pub fn drop_procedure(
        &mut self,
        database: &str,
        name: &str,
        if_exists: bool,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        if db.procedures.remove(name).is_none() && !if_exists {
            return Err(CatalogError::ProcedureNotFound(name.to_string()));
        }
        Ok(())
    }

    pub fn get_procedure(
        &self,
        database: &str,
        name: &str,
    ) -> Result<&ProcedureCatalog, CatalogError> {
        self.databases
            .get(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?
            .procedures
            .get(name)
            .ok_or_else(|| CatalogError::ProcedureNotFound(name.to_string()))
    }

    pub fn list_procedures(&self, database: &str) -> Result<Vec<&ProcedureCatalog>, CatalogError> {
        Ok(self
            .databases
            .get(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?
            .procedures
            .values()
            .collect())
    }

    pub fn list_all_procedures(&self) -> Vec<(String, &ProcedureCatalog)> {
        self.databases
            .iter()
            .flat_map(|(db_name, db)| {
                db.procedures
                    .values()
                    .map(move |p| (db_name.clone(), p))
            })
            .collect()
    }

    // -----------------------------------------------------------------------
    // Trigger methods
    // -----------------------------------------------------------------------

    pub fn create_trigger(
        &mut self,
        database: &str,
        trigger: TriggerCatalog,
        if_not_exists: bool,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        if db.triggers.contains_key(&trigger.name) {
            if if_not_exists {
                return Ok(());
            }
            return Err(CatalogError::TriggerExists(trigger.name));
        }
        db.triggers.insert(trigger.name.clone(), trigger);
        Ok(())
    }

    pub fn drop_trigger(
        &mut self,
        database: &str,
        name: &str,
        if_exists: bool,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        if db.triggers.remove(name).is_none() && !if_exists {
            return Err(CatalogError::TriggerNotFound(name.to_string()));
        }
        Ok(())
    }

    /// Returns triggers for a given table, timing, and event, in creation order.
    pub fn get_triggers_for_table<'a>(
        &'a self,
        database: &str,
        table: &str,
        timing: &str,
        event: &str,
    ) -> Vec<&'a TriggerCatalog> {
        let Some(db) = self.databases.get(database) else {
            return vec![];
        };
        let timing_upper = timing.to_ascii_uppercase();
        let event_upper = event.to_ascii_uppercase();
        db.triggers
            .values()
            .filter(|t| {
                t.table_name.eq_ignore_ascii_case(table)
                    && t.timing.to_ascii_uppercase() == timing_upper
                    && t.event.to_ascii_uppercase() == event_upper
            })
            .collect()
    }

    pub fn list_triggers(&self, database: &str) -> Result<Vec<&TriggerCatalog>, CatalogError> {
        Ok(self
            .databases
            .get(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?
            .triggers
            .values()
            .collect())
    }

    // -----------------------------------------------------------------------
    // Event methods
    // -----------------------------------------------------------------------

    pub fn create_event(
        &mut self,
        database: &str,
        event: EventCatalog,
        if_not_exists: bool,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        if db.events.contains_key(&event.name) {
            if if_not_exists {
                return Ok(());
            }
            return Err(CatalogError::EventExists(event.name));
        }
        db.events.insert(event.name.clone(), event);
        Ok(())
    }

    pub fn drop_event(
        &mut self,
        database: &str,
        name: &str,
        if_exists: bool,
    ) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        if db.events.remove(name).is_none() && !if_exists {
            return Err(CatalogError::EventNotFound(name.to_string()));
        }
        Ok(())
    }

    pub fn list_events(&self, database: &str) -> Result<Vec<&EventCatalog>, CatalogError> {
        Ok(self
            .databases
            .get(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?
            .events
            .values()
            .collect())
    }

    pub fn alter_event_enabled(&mut self, database: &str, name: &str, enabled: bool) -> Result<(), CatalogError> {
        let db = self
            .databases
            .get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let ev = db.events.get_mut(name).ok_or_else(|| CatalogError::EventNotFound(name.to_string()))?;
        ev.enabled = enabled;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // View management
    // -----------------------------------------------------------------------

    pub fn create_view(&mut self, database: &str, name: &str, body: String, or_replace: bool) -> Result<(), CatalogError> {
        let db = self.databases.get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        let key = name.to_ascii_lowercase();
        if !or_replace && db.views.contains_key(&key) {
            return Err(CatalogError::TableExists(name.to_string()));
        }
        db.views.insert(key, body);
        Ok(())
    }

    pub fn drop_view(&mut self, database: &str, name: &str, if_exists: bool) -> Result<(), CatalogError> {
        let db = self.databases.get_mut(database)
            .ok_or_else(|| CatalogError::DatabaseNotFound(database.to_string()))?;
        if db.views.remove(&name.to_ascii_lowercase()).is_none() && !if_exists {
            return Err(CatalogError::TableNotFound(name.to_string()));
        }
        Ok(())
    }

    pub fn get_view(&self, database: &str, name: &str) -> Option<&str> {
        self.databases.get(database)?.views.get(&name.to_ascii_lowercase()).map(|s| s.as_str())
    }

    pub fn list_views(&self, database: &str) -> Vec<(String, String)> {
        self.databases
            .get(database)
            .map(|db| {
                db.views
                    .iter()
                    .map(|(name, def)| (name.clone(), def.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn default_next_row_id() -> u64 {
    1
}

fn default_rows_loaded() -> bool {
    true
}

/// Global timezone offset in seconds. Default: UTC+8 (28800).
/// Can be changed at startup via `set_timezone_offset()`.
static TIMEZONE_OFFSET_SECS: AtomicI64 = AtomicI64::new(8 * 3600);

/// Set the global timezone offset in seconds from UTC.
/// E.g. `set_timezone_offset(8 * 3600)` for UTC+8, `set_timezone_offset(-5 * 3600)` for UTC-5.
pub fn set_timezone_offset(offset_secs: i64) {
    TIMEZONE_OFFSET_SECS.store(offset_secs, AtomicOrdering::Relaxed);
}

/// Get the current global timezone offset in seconds from UTC.
pub fn get_timezone_offset() -> i64 {
    TIMEZONE_OFFSET_SECS.load(AtomicOrdering::Relaxed)
}

/// Return the configured timezone as a MySQL-style offset string, e.g. "+08:00", "-05:00".
pub fn timezone_offset_str() -> String {
    let secs = get_timezone_offset();
    let sign = if secs >= 0 { '+' } else { '-' };
    let abs_secs = secs.unsigned_abs();
    let hours = abs_secs / 3600;
    let minutes = (abs_secs % 3600) / 60;
    format!("{}{:02}:{:02}", sign, hours, minutes)
}

/// Return a short timezone name for system_time_zone variable.
pub fn timezone_name() -> String {
    let secs = get_timezone_offset();
    match secs {
        28800 => "CST".to_string(),   // China Standard Time (UTC+8)
        32400 => "JST".to_string(),   // Japan Standard Time (UTC+9)
        0 => "UTC".to_string(),
        _ => timezone_offset_str(),   // fallback to "+HH:MM" format
    }
}

/// Parse a timezone string like "+08:00", "-05:30", "UTC", "CST", "+8" into offset seconds.
pub fn parse_timezone_offset(tz: &str) -> Option<i64> {
    let tz = tz.trim();
    let upper = tz.to_ascii_uppercase();
    match upper.as_str() {
        "UTC" | "GMT" => return Some(0),
        "CST" => return Some(8 * 3600),   // China Standard Time
        "JST" => return Some(9 * 3600),   // Japan Standard Time
        "KST" => return Some(9 * 3600),   // Korea Standard Time
        "EST" => return Some(-5 * 3600),
        "PST" => return Some(-8 * 3600),
        "MST" => return Some(-7 * 3600),
        "CET" => return Some(1 * 3600),
        "EET" => return Some(2 * 3600),
        "IST" => return Some(5 * 3600 + 30 * 60), // India Standard Time
        "SYSTEM" => return Some(get_timezone_offset()),
        _ => {}
    }
    // Parse "+HH:MM", "-HH:MM", "+H", "-H"
    if tz.starts_with('+') || tz.starts_with('-') {
        let sign: i64 = if tz.starts_with('-') { -1 } else { 1 };
        let rest = &tz[1..];
        if let Some(colon) = rest.find(':') {
            let h: i64 = rest[..colon].parse().ok()?;
            let m: i64 = rest[colon + 1..].parse().ok()?;
            return Some(sign * (h * 3600 + m * 60));
        } else {
            let h: i64 = rest.parse().ok()?;
            return Some(sign * h * 3600);
        }
    }
    None
}

/// Generate a MySQL-compatible timestamp string (YYYY-MM-DD HH:MM:SS) in the configured timezone.
pub fn now_mysql_timestamp() -> String {
    let epoch_secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let offset = get_timezone_offset();
    let adjusted = (epoch_secs as i64 + offset) as u64;
    epoch_secs_to_datetime(adjusted)
}

/// Convert epoch seconds (already adjusted for timezone) to "YYYY-MM-DD HH:MM:SS".
pub fn epoch_secs_to_datetime(secs: u64) -> String {
    let days = secs / 86400;
    let time_of_day = secs % 86400;
    let hours = time_of_day / 3600;
    let minutes = (time_of_day % 3600) / 60;
    let seconds = time_of_day % 60;
    let (y, m, d) = civil_from_days(days as i64);
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", y, m, d, hours, minutes, seconds)
}

/// Civil date from day count since 1970-01-01 (Howard Hinnant algorithm).
pub fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

/// Convert civil date to days since 1970-01-01 (Howard Hinnant inverse).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

fn is_builtin_database(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "system" | "default" | "information_schema" | "performance_schema"
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessPath {
    FullScan,
    IndexLookup { index_name: String, used_key_parts: usize },
    IndexRangeScan { index_name: String, used_key_parts: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableScan {
    pub table: TableCatalog,
    pub access_path: AccessPath,
    pub using_index_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexExtremum {
    pub index_name: String,
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexCount {
    pub index_name: String,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniqueConflict {
    pub index_name: String,
    pub row: Row,
    pub predicates: Vec<RowPredicate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedPredicate {
    index: usize,
    data_type: String,
    operator: PredicateOperator,
    value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedUpdate {
    index: usize,
    value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexAccessCandidate {
    index_name: String,
    index_columns: Vec<String>,
    access_path: AccessPath,
    key_rows: Vec<IndexKeyRow>,
    score: (usize, usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexExtremumCandidate {
    index_name: String,
    value: Option<String>,
    score: (usize, usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexCountCandidate {
    index_name: String,
    count: usize,
    score: (usize, usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexKeyRow {
    row_id: u64,
    key_values: Vec<String>,
}

fn find_column_index(table: &TableCatalog, column: &str) -> Result<usize, CatalogError> {
    table
        .columns
        .iter()
        .position(|candidate| candidate.name.eq_ignore_ascii_case(column))
        .ok_or_else(|| CatalogError::ColumnNotFound(column.to_string()))
}

fn find_column_data_type<'a>(table: &'a TableCatalog, column: &str) -> Result<&'a str, CatalogError> {
    table
        .columns
        .iter()
        .find(|candidate| candidate.name.eq_ignore_ascii_case(column))
        .map(|column| column.data_type.as_str())
        .ok_or_else(|| CatalogError::ColumnNotFound(column.to_string()))
}

fn resolve_predicate(
    table: &TableCatalog,
    predicate: &RowPredicate,
) -> Result<ResolvedPredicate, CatalogError> {
    Ok(ResolvedPredicate {
        index: find_column_index(table, &predicate.column)?,
        data_type: find_column_data_type(table, &predicate.column)?.to_string(),
        operator: predicate.operator,
        value: predicate.value.clone(),
    })
}

fn choose_best_index_access(
    table: &TableCatalog,
    predicates: &[RowPredicate],
) -> Result<Option<IndexAccessCandidate>, CatalogError> {
    let mut best_candidate = None;
    for index in &table.indexes {
        let Some(candidate) = build_index_access_candidate(table, index, predicates)? else {
            continue;
        };
        let replace = best_candidate
            .as_ref()
            .is_none_or(|current: &IndexAccessCandidate| candidate.score > current.score);
        if replace {
            best_candidate = Some(candidate);
        }
    }
    Ok(best_candidate)
}

fn build_index_access_candidate(
    table: &TableCatalog,
    index: &IndexCatalog,
    predicates: &[RowPredicate],
) -> Result<Option<IndexAccessCandidate>, CatalogError> {
    if predicates.is_empty() {
        return Ok(None);
    }

    let mut key_predicates = Vec::new();
    let mut used_key_parts = 0_usize;
    let mut range_used = false;

    for column_name in &index.columns {
        let Some(predicate) = find_index_column_predicate(predicates, column_name, range_used) else {
            break;
        };
        let data_type = find_column_data_type(table, column_name)?.to_string();
        used_key_parts += 1;
        range_used = !matches!(predicate.operator, PredicateOperator::Eq);
        key_predicates.push(ResolvedPredicate {
            index: find_column_index(table, column_name)?,
            data_type,
            operator: predicate.operator,
            value: predicate.value.clone(),
        });
        if range_used {
            break;
        }
    }

    if key_predicates.is_empty() {
        return Ok(None);
    }

    let key_rows = if let Some(btree) = &index.btree {
        btree
            .range_scan(None, None)
            .into_iter()
            .filter_map(|(encoded_key, row_ids)| {
                let key_values = decode_index_values(&encoded_key);
                key_matches_predicates(&key_values, &key_predicates)
                    .then_some((key_values, row_ids))
            })
            .flat_map(|(key_values, row_ids)| {
                row_ids.into_iter().map(move |row_id| IndexKeyRow {
                    row_id,
                    key_values: key_values.clone(),
                })
            })
            .collect::<Vec<_>>()
    } else {
        index
            .entries
            .iter()
            .filter_map(|(encoded_key, row_ids)| {
                let key_values = decode_index_values(encoded_key);
                key_matches_predicates(&key_values, &key_predicates)
                    .then_some((key_values, row_ids))
            })
            .flat_map(|(key_values, row_ids)| {
                row_ids.iter().copied().map(move |row_id| IndexKeyRow {
                    row_id,
                    key_values: key_values.clone(),
                })
            })
            .collect::<Vec<_>>()
    };
    let key_rows = dedupe_key_rows_preserving_order(key_rows);

    let access_path = if range_used {
        AccessPath::IndexRangeScan {
            index_name: index.name.clone(),
            used_key_parts,
        }
    } else {
        AccessPath::IndexLookup {
            index_name: index.name.clone(),
            used_key_parts,
        }
    };

    Ok(Some(IndexAccessCandidate {
        index_name: index.name.clone(),
        index_columns: index.columns.clone(),
        access_path,
        key_rows,
        score: (used_key_parts, if range_used { 0 } else { 1 }),
    }))
}

fn build_index_extremum_candidate(
    table: &TableCatalog,
    index: &IndexCatalog,
    predicates: &[RowPredicate],
    column: &str,
    min_mode: bool,
) -> Result<Option<IndexExtremumCandidate>, CatalogError> {
    let Some(target_position) = index
        .columns
        .iter()
        .position(|index_column| index_column.eq_ignore_ascii_case(column))
    else {
        return Ok(None);
    };
    let target_data_type = find_column_data_type(table, column)?.to_string();

    let mut predicate_specs = Vec::with_capacity(predicates.len());
    for predicate in predicates {
        let Some(position) = index
            .columns
            .iter()
            .position(|index_column| index_column.eq_ignore_ascii_case(&predicate.column))
        else {
            return Ok(None);
        };
        predicate_specs.push(ResolvedPredicate {
            index: position,
            data_type: find_column_data_type(table, &predicate.column)?.to_string(),
            operator: predicate.operator,
            value: predicate.value.clone(),
        });
    }

    let equality_prefix_len = index
        .columns
        .iter()
        .take_while(|column_name| {
            predicates.iter().any(|predicate| {
                predicate.column.eq_ignore_ascii_case(column_name)
                    && predicate.operator == PredicateOperator::Eq
            })
        })
        .count();

    let mut best_value = None;
    let encoded_keys: Vec<String> = if let Some(btree) = &index.btree {
        btree.range_scan(None, None).into_iter().map(|(k, _)| k).collect()
    } else {
        index.entries.keys().cloned().collect()
    };
    for encoded_key in &encoded_keys {
        let key_values = decode_index_values(encoded_key);
        if !key_matches_predicates(&key_values, &predicate_specs) {
            continue;
        }
        let Some(candidate_value) = key_values.get(target_position) else {
            continue;
        };
        let replace = best_value.as_ref().is_none_or(|current: &String| {
            let ordering = compare_values(&target_data_type, candidate_value, current);
            if min_mode {
                ordering == Ordering::Less
            } else {
                ordering == Ordering::Greater
            }
        });
        if replace {
            best_value = Some(candidate_value.clone());
        }
    }

    Ok(Some(IndexExtremumCandidate {
        index_name: index.name.clone(),
        value: best_value,
        score: (equality_prefix_len, usize::MAX.saturating_sub(target_position)),
    }))
}

fn build_index_count_candidate(
    table: &TableCatalog,
    index: &IndexCatalog,
    predicates: &[RowPredicate],
    column: Option<&str>,
) -> Result<Option<IndexCountCandidate>, CatalogError> {
    if let Some(column) = column
        && !index
            .columns
            .iter()
            .any(|index_column| index_column.eq_ignore_ascii_case(column))
    {
        return Ok(None);
    }

    let mut predicate_specs = Vec::with_capacity(predicates.len());
    for predicate in predicates {
        let Some(position) = index
            .columns
            .iter()
            .position(|index_column| index_column.eq_ignore_ascii_case(&predicate.column))
        else {
            return Ok(None);
        };
        predicate_specs.push(ResolvedPredicate {
            index: position,
            data_type: find_column_data_type(table, &predicate.column)?.to_string(),
            operator: predicate.operator,
            value: predicate.value.clone(),
        });
    }

    let equality_prefix_len = index
        .columns
        .iter()
        .take_while(|column_name| {
            predicates.iter().any(|predicate| {
                predicate.column.eq_ignore_ascii_case(column_name)
                    && predicate.operator == PredicateOperator::Eq
            })
        })
        .count();

    let count_column_index = column.and_then(|column_name| {
        index
            .columns
            .iter()
            .position(|index_column| index_column.eq_ignore_ascii_case(column_name))
    });

    let count = dedupe_row_ids_preserving_order(
        if let Some(btree) = &index.btree {
            btree
                .range_scan(None, None)
                .into_iter()
                .filter_map(|(encoded_key, row_ids)| {
                    let key_values = decode_index_values(&encoded_key);
                    let countable = count_column_index
                        .and_then(|idx| key_values.get(idx))
                        .map(|value| value != NULL_SENTINEL)
                        .unwrap_or(true);
                    (countable && key_matches_predicates(&key_values, &predicate_specs))
                        .then_some(row_ids)
                })
                .flatten()
                .collect()
        } else {
            index
                .entries
                .iter()
                .filter_map(|(encoded_key, row_ids)| {
                    let key_values = decode_index_values(encoded_key);
                    let countable = count_column_index
                        .and_then(|idx| key_values.get(idx))
                        .map(|value| value != NULL_SENTINEL)
                        .unwrap_or(true);
                    (countable && key_matches_predicates(&key_values, &predicate_specs))
                        .then_some(row_ids.clone())
                })
                .flatten()
                .collect()
        },
    )
    .len();

    Ok(Some(IndexCountCandidate {
        index_name: index.name.clone(),
        count,
        score: (equality_prefix_len, usize::from(column.is_some())),
    }))
}

fn find_index_column_predicate<'a>(
    predicates: &'a [RowPredicate],
    column_name: &str,
    range_used: bool,
) -> Option<&'a RowPredicate> {
    if let Some(predicate) = predicates.iter().find(|predicate| {
        predicate.column.eq_ignore_ascii_case(column_name) && predicate.operator == PredicateOperator::Eq
    }) {
        return Some(predicate);
    }

    if range_used {
        return None;
    }

    predicates.iter().find(|predicate| {
        predicate.column.eq_ignore_ascii_case(column_name)
            && matches!(
                predicate.operator,
                PredicateOperator::Lt
                    | PredicateOperator::Lte
                    | PredicateOperator::Gt
                    | PredicateOperator::Gte
            )
    })
}

fn key_matches_predicates(values: &[String], predicates: &[ResolvedPredicate]) -> bool {
    predicates.iter().enumerate().all(|(index, predicate)| {
        values.get(index).is_some_and(|value| {
            predicate_matches_value(
                &predicate.data_type,
                value,
                predicate.operator,
                &predicate.value,
            )
        })
    })
}

fn dedupe_key_rows_preserving_order(key_rows: Vec<IndexKeyRow>) -> Vec<IndexKeyRow> {
    let mut seen = BTreeSet::new();
    key_rows
        .into_iter()
        .filter(|key_row| seen.insert(key_row.row_id))
        .collect()
}

fn dedupe_row_ids_preserving_order(row_ids: Vec<u64>) -> Vec<u64> {
    let mut seen = BTreeSet::new();
    row_ids
        .into_iter()
        .filter(|row_id| seen.insert(*row_id))
        .collect()
}

fn index_covers_columns(index_columns: &[String], required_columns: &[String]) -> bool {
    required_columns.iter().all(|required_column| {
        index_columns
            .iter()
            .any(|index_column| index_column.eq_ignore_ascii_case(required_column))
    })
}

fn project_covering_key_values(
    index_columns: &[String],
    key_values: &[String],
    required_columns: &[String],
) -> Vec<String> {
    required_columns
        .iter()
        .filter_map(|required_column| {
            index_columns
                .iter()
                .position(|index_column| index_column.eq_ignore_ascii_case(required_column))
                .and_then(|position| key_values.get(position).cloned())
        })
        .collect()
}

/// Pads rows that have fewer values than the current column count.
/// This supports "instant ADD COLUMN" where new columns are added to metadata
/// without modifying existing rows.  Short rows receive the column default value.
fn normalize_rows_to_schema(table: &mut TableCatalog) {
    let num_columns = table.columns.len();
    for row in &mut table.rows {
        while row.values.len() < num_columns {
            let col_idx = row.values.len();
            let default = table
                .columns
                .get(col_idx)
                .and_then(|c| c.default_value.clone())
                .unwrap_or_default();
            row.values.push(default);
        }
    }
}

fn rebuild_table_indexes(table: &mut TableCatalog) -> Result<(), CatalogError> {
    normalize_rows_to_schema(table);
    let index_specs = table
        .indexes
        .iter()
        .map(|index| (index.name.clone(), index.columns.clone(), index.unique))
        .collect::<Vec<_>>();
    let mut rebuilt_indexes = Vec::with_capacity(index_specs.len());
    for (name, columns, unique) in index_specs {
        let column_indexes = columns
            .iter()
            .map(|column| find_column_index(table, column))
            .collect::<Result<Vec<_>, CatalogError>>()?;
        let mut entries = BTreeMap::new();
        for row in &table.rows {
            if !row.is_live() {
                continue;
            }
            let key_has_nullable_null = index_key_has_nullable_null(table, &column_indexes, &row.values);
            let key = encode_index_values(
                column_indexes
                    .iter()
                    .filter_map(|column_index| row.values.get(*column_index).map(String::as_str)),
            );
            let bucket = entries.entry(key).or_insert_with(Vec::new);
            if unique && !bucket.is_empty() && !key_has_nullable_null {
                return Err(CatalogError::UniqueIndexViolation(name));
            }
            bucket.push(row.row_id);
        }
        rebuilt_indexes.push(IndexCatalog {
            name,
            columns,
            unique,
            btree: {
                let mut tree = BPlusTree::new(64);
                for (k, v) in &entries {
                    tree.insert(k.clone(), v.clone());
                }
                Some(tree)
            },
            entries,
        });
    }
    table.indexes = rebuilt_indexes;
    Ok(())
}

fn encode_index_values<'a>(values: impl IntoIterator<Item = &'a str>) -> String {
    values
        .into_iter()
        .map(|value| format!("{}:{}", value.len(), value))
        .collect::<Vec<_>>()
        .join("|")
}

fn index_key_has_nullable_null(
    table: &TableCatalog,
    column_indexes: &[usize],
    values: &[String],
) -> bool {
    column_indexes.iter().any(|column_index| {
        table
            .columns
            .get(*column_index)
            .map(|column| column.nullable)
            .unwrap_or(false)
            && values
                .get(*column_index)
                .map(|value| value == NULL_SENTINEL)
                .unwrap_or(true)
    })
}

fn decode_index_values(encoded: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut cursor = 0_usize;

    while cursor < encoded.len() {
        let Some(colon_offset) = encoded[cursor..].find(':') else {
            break;
        };
        let colon_index = cursor + colon_offset;
        let Ok(value_len) = encoded[cursor..colon_index].parse::<usize>() else {
            break;
        };
        let value_start = colon_index + 1;
        let value_end = value_start.saturating_add(value_len);
        if value_end > encoded.len() {
            break;
        }
        values.push(encoded[value_start..value_end].to_string());
        cursor = value_end;
        if cursor < encoded.len() && encoded[cursor..].starts_with('|') {
            cursor += 1;
        }
    }

    values
}

fn row_matches_all(row: &Row, predicates: &[ResolvedPredicate]) -> bool {
    predicates.iter().all(|predicate| {
        row.values.get(predicate.index).is_some_and(|candidate| {
            predicate_matches_value(
                &predicate.data_type,
                candidate,
                predicate.operator,
                &predicate.value,
            )
        })
    })
}

fn predicate_matches_value(
    data_type: &str,
    left: &str,
    operator: PredicateOperator,
    right: &str,
) -> bool {
    // NULL sentinel; only IS NULL / IS NOT NULL should match it.
    if left == NULL_SENTINEL {
        return match operator {
            PredicateOperator::IsNull => true,
            PredicateOperator::IsNotNull => false,
            _ => false,
        };
    }
    let ordering = compare_values(data_type, left, right);
    match operator {
        PredicateOperator::Eq => ordering == Ordering::Equal,
        PredicateOperator::NotEq => ordering != Ordering::Equal,
        PredicateOperator::Lt => ordering == Ordering::Less,
        PredicateOperator::Lte => matches!(ordering, Ordering::Less | Ordering::Equal),
        PredicateOperator::Gt => ordering == Ordering::Greater,
        PredicateOperator::Gte => matches!(ordering, Ordering::Greater | Ordering::Equal),
        PredicateOperator::Like => like_matches(left, right),
        PredicateOperator::NotLike => !like_matches(left, right),
        PredicateOperator::IsNull => left == NULL_SENTINEL,
        PredicateOperator::IsNotNull => left != NULL_SENTINEL,
    }
}

fn like_matches(value: &str, pattern: &str) -> bool {
    like_matches_bytes(value.as_bytes(), pattern.as_bytes())
}

fn like_matches_bytes(value: &[u8], pattern: &[u8]) -> bool {
    match pattern.split_first() {
        None => value.is_empty(),
        Some((&b'%', rest)) => {
            like_matches_bytes(value, rest)
                || (!value.is_empty() && like_matches_bytes(&value[1..], pattern))
        }
        Some((&b'_', rest)) => !value.is_empty() && like_matches_bytes(&value[1..], rest),
        Some((&byte, rest)) => {
            !value.is_empty() && value[0] == byte && like_matches_bytes(&value[1..], rest)
        }
    }
}

fn compare_values(data_type: &str, left: &str, right: &str) -> Ordering {
    let dt_upper = data_type
        .split('(')
        .next()
        .unwrap_or(data_type)
        .trim()
        .to_ascii_uppercase();
    match dt_upper.as_str() {
        "INT" | "INTEGER" | "BIGINT" | "TINYINT" | "SMALLINT" | "MEDIUMINT" => left
            .parse::<i64>()
            .ok()
            .zip(right.parse::<i64>().ok())
            .map_or_else(|| left.cmp(right), |(left, right)| left.cmp(&right)),
        "DECIMAL" | "FLOAT" | "DOUBLE" | "NUMERIC" | "REAL" => left
            .parse::<f64>()
            .ok()
            .zip(right.parse::<f64>().ok())
            .map_or_else(|| left.cmp(right), |(lv, rv)| lv.partial_cmp(&rv).unwrap_or(Ordering::Equal)),
        _ => {
            // Numeric fallback: if both parse as f64, compare numerically
            if let (Ok(lv), Ok(rv)) = (left.parse::<f64>(), right.parse::<f64>()) {
                lv.partial_cmp(&rv).unwrap_or(Ordering::Equal)
            } else {
                left.cmp(right)
            }
        }
    }
}

/// Evaluate a simple assignment expression like `col + 1` or `price * 1.5`.
/// Returns the computed string value, or the input unchanged if it's not arithmetic.
fn evaluate_assignment_expr(value: &str, columns: &[ColumnCatalog], row_values: &[String]) -> String {
    let bytes = value.as_bytes();
    let n = bytes.len();
    let mut i = 1; // start at 1 to avoid treating unary minus as binary op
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
        if b == b'+' || b == b'-' || b == b'*' || b == b'/' {
            let op = b as char;
            let left_str = value[..i].trim();
            let right_str = value[i + 1..].trim();
            let left_val = resolve_arithmetic_operand(left_str, columns, row_values);
            let right_val = resolve_arithmetic_operand(right_str, columns, row_values);
            if let (Some(l), Some(r)) = (left_val, right_val) {
                let result = match op {
                    '+' => l + r,
                    '-' => l - r,
                    '*' => l * r,
                    '/' => if r != 0.0 { l / r } else { return NULL_SENTINEL.to_string() },
                    _ => return value.to_string(),
                };
                if result.fract() == 0.0 && result.abs() < 1e15_f64 {
                    return format!("{}", result as i64);
                } else {
                    // Round to reasonable decimal places
                    return format!("{:.6}", result).trim_end_matches('0').trim_end_matches('.').to_string();
                }
            }
        }
        i += 1;
    }
    if let Some(current_value) = resolve_assignment_column_value(value.trim(), columns, row_values) {
        return current_value;
    }
    value.to_string()
}

fn resolve_assignment_column_value(
    input: &str,
    columns: &[ColumnCatalog],
    row_values: &[String],
) -> Option<String> {
    if input.is_empty() {
        return None;
    }
    for (index, column) in columns.iter().enumerate() {
        if column.name.eq_ignore_ascii_case(input)
            || input
                .rsplit_once('.')
                .map(|(_, bare)| column.name.eq_ignore_ascii_case(bare))
                .unwrap_or(false)
        {
            return row_values.get(index).cloned();
        }
    }
    None
}

/// Resolve an arithmetic operand to f64: either a column reference or a literal number.
fn resolve_arithmetic_operand(s: &str, columns: &[ColumnCatalog], row_values: &[String]) -> Option<f64> {
    if let Ok(v) = s.parse::<f64>() {
        return Some(v);
    }
    let col_lower = s.to_ascii_lowercase();
    for (i, col) in columns.iter().enumerate() {
        if col.name.to_ascii_lowercase() == col_lower {
            return row_values.get(i)?.parse::<f64>().ok();
        }
    }
    None
}

fn normalize_user_key(username: &str) -> String {
    username.trim().to_ascii_lowercase()
}

fn bootstrap_user_map() -> BTreeMap<String, UserCatalog> {
    BTreeMap::new()
}

pub fn mysql_native_password_verifier(password: &str) -> String {
    let stage1 = sha1_bytes(password.as_bytes());
    let stage2 = sha1_bytes(&stage1);
    format!("*{}", bytes_to_upper_hex(&stage2))
}

pub fn is_mysql_native_password_verifier(value: &str) -> bool {
    value.len() == 41
        && value.starts_with('*')
        && value[1..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn normalize_mysql_native_password_verifier(value: &str) -> String {
    if is_mysql_native_password_verifier(value) {
        format!("*{}", value[1..].to_ascii_uppercase())
    } else {
        mysql_native_password_verifier(value)
    }
}

pub fn verify_mysql_native_password_auth_response(
    password_verifier: &str,
    auth_plugin_data: &[u8],
    auth_response: &[u8],
) -> bool {
    let normalized = normalize_mysql_native_password_verifier(password_verifier);
    if auth_response.is_empty() {
        return normalized == mysql_native_password_verifier("");
    }
    if auth_response.len() != 20 {
        return false;
    }

    let Some(stage2) = decode_mysql_native_password_verifier(&normalized) else {
        return false;
    };

    let mut stage3_input = Vec::with_capacity(auth_plugin_data.len() + stage2.len());
    stage3_input.extend_from_slice(auth_plugin_data);
    stage3_input.extend_from_slice(&stage2);
    let stage3 = sha1_bytes(&stage3_input);
    let stage1: Vec<u8> = auth_response
        .iter()
        .zip(stage3.iter())
        .map(|(left, right)| left ^ right)
        .collect();

    sha1_bytes(&stage1) == stage2
}

fn decode_mysql_native_password_verifier(value: &str) -> Option<Vec<u8>> {
    if !is_mysql_native_password_verifier(value) {
        return None;
    }

    let mut bytes = Vec::with_capacity(20);
    let encoded = value.as_bytes();
    for index in (1..encoded.len()).step_by(2) {
        let high = hex_value(encoded[index])?;
        let low = hex_value(encoded[index + 1])?;
        bytes.push((high << 4) | low);
    }
    Some(bytes)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn bytes_to_upper_hex(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(nibble_to_hex(byte >> 4));
        encoded.push(nibble_to_hex(byte & 0x0f));
    }
    encoded
}

fn nibble_to_hex(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + nibble - 10) as char,
        _ => unreachable!("hex nibble must be in range 0..=15"),
    }
}

fn sha1_bytes(input: &[u8]) -> Vec<u8> {
    let mut hasher = Sha1::new();
    hasher.update(input);
    hasher.finalize().to_vec()
}

#[cfg(test)]
mod tests {
    use super::{
        default_next_row_id, encode_index_values, is_mysql_native_password_verifier, AccessPath,
        Catalog, CatalogError, ColumnCatalog, DatabaseCatalog, PredicateOperator, Row,
        RowPredicate, RowUpdate, TableCatalog, TableHeap,
    };
    use std::{
        collections::BTreeMap,
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn temp_dir(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should work")
            .as_nanos();
        std::env::temp_dir().join(format!("fydb-storage-{name}-{unique}"))
    }

    #[test]
    fn create_database_once() {
        let mut catalog = Catalog::default();
        assert!(catalog.create_database("system"));
        assert!(!catalog.create_database("system"));
        assert_eq!(catalog.list_databases(), vec!["system"]);
    }

    #[test]
    fn drop_database_rejects_builtin_and_removes_user_database() {
        let mut catalog = Catalog::bootstrap();
        catalog.create_database("archive");
        catalog
            .drop_database("archive")
            .expect("user database should be dropped");
        assert!(!catalog.database_exists("archive"));

        let error = catalog
            .drop_database("default")
            .expect_err("builtin database should be protected");
        assert!(matches!(error, CatalogError::InvalidAlter(_)));
    }

    #[test]
    fn bootstrap_catalog_contains_system_databases() {
        let catalog = Catalog::bootstrap();
        assert!(catalog.database_exists("system"));
        assert!(catalog.database_exists("default"));
        assert!(catalog.database_exists("information_schema"));
        assert!(catalog.database_exists("performance_schema"));
        // Users are no longer seeded at the catalog layer; the engine
        // creates root from env-var credentials and test helpers add
        // the "fydb" account directly.
    }

    #[test]
    fn ensure_builtin_databases_adds_information_schema() {
        let mut catalog = Catalog::default();
        assert!(catalog.ensure_builtin_databases());
        assert!(catalog.database_exists("system"));
        assert!(catalog.database_exists("default"));
        assert!(catalog.database_exists("information_schema"));
        assert!(catalog.database_exists("performance_schema"));
        assert!(!catalog.ensure_builtin_databases());
    }

    #[test]
    fn create_insert_and_read_table() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .insert_row(
                "default",
                "users",
                vec!["1".to_string(), "alice".to_string()],
            )
            .expect("row should be inserted");

        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        assert_eq!(table.rows.len(), 1);
        assert_eq!(table.rows[0].values[1], "alice");
    }

    #[test]
    fn update_and_delete_rows_with_predicate() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .insert_row("default", "users", vec!["1".to_string(), "alice".to_string()])
            .expect("row 1 should be inserted");
        catalog
            .insert_row("default", "users", vec!["2".to_string(), "bob".to_string()])
            .expect("row 2 should be inserted");

        let updated = catalog
            .update_rows(
                "default",
                "users",
                &[RowUpdate {
                    column: "name".to_string(),
                    value: "robert".to_string(),
                }],
                &[RowPredicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "2".to_string(),
                }],
            )
            .expect("row should be updated");
        assert_eq!(updated, 1);

        let filtered = catalog
            .scan_rows(
                "default",
                "users",
                Some(&RowPredicate {
                    column: "name".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "robert".to_string(),
                }),
            )
            .expect("scan should succeed");
        assert_eq!(filtered.rows.len(), 1);
        assert_eq!(filtered.rows[0].values[0], "2");

        let deleted = catalog
            .delete_rows(
                "default",
                "users",
                &[RowPredicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "1".to_string(),
                }],
            )
            .expect("row should be deleted");
        assert_eq!(deleted, 1);
        let live_rows = catalog
            .scan_rows("default", "users", None)
            .expect("scan should return visible rows");
        assert_eq!(live_rows.rows.len(), 1);
        assert_eq!(live_rows.rows[0].values[0], "2");
        assert_eq!(live_rows.rows[0].values[1], "robert");

        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        assert_eq!(table.rows.len(), 3);
        assert_eq!(table.rows[0].row_id, 1);
        assert_eq!(table.rows[1].deleted_transaction_id, Some(0));
        assert_eq!(table.rows[1].row_id, 2);
        assert_eq!(table.rows[2].created_transaction_id, 0);
        assert_eq!(table.rows[2].row_id, 3);
        assert_eq!(table.rows[2].previous_version_row_id, Some(2));
        assert!(table.rows[2].is_live());
    }

    #[test]
    fn repair_row_metadata_assigns_row_ids_and_next_row_id_for_legacy_rows() {
        let mut catalog = Catalog::default();
        catalog.create_database("default");
        catalog.databases.insert(
            "default".to_string(),
            DatabaseCatalog {
                name: "default".to_string(),
                tables: BTreeMap::from([(
                    "users".to_string(),
                    TableCatalog {
                        name: "users".to_string(),
                        columns: vec![
                            ColumnCatalog {
                                name: "id".to_string(),
                                data_type: "INT".to_string(),
                                nullable: false,
            default_value: None,
            auto_increment: false,
                            },
                            ColumnCatalog {
                                name: "name".to_string(),
                                data_type: "TEXT".to_string(),
                                nullable: false,
            default_value: None,
            auto_increment: false,
                            },
                        ],
                        indexes: Vec::new(),
                        next_row_id: default_next_row_id(),
                        rows: vec![
                            Row {
                                values: vec!["1".to_string(), "alice".to_string()],
                                row_id: 0,
                                created_transaction_id: 0,
                                deleted_transaction_id: None,
                                previous_version_row_id: None,
                                lsn: 0,
                            },
                            Row {
                                values: vec!["1".to_string(), "alicia".to_string()],
                                row_id: 0,
                                created_transaction_id: 3,
                                deleted_transaction_id: None,
                                previous_version_row_id: None,
                                lsn: 0,
                            },
                        ],
                        rows_loaded: true,
                        heap_path: None,
                        partition_spec: None,
                        comment: None,
                        created_at: None,
                        updated_at: None,
                    },
                )]),
                procedures: BTreeMap::new(),
                triggers: BTreeMap::new(),
                events: BTreeMap::new(),
                views: BTreeMap::new(),
            },
        );

        assert!(catalog.repair_row_metadata());

        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        assert_eq!(table.rows[0].row_id, 1);
        assert_eq!(table.rows[1].row_id, 2);
        assert_eq!(table.next_row_id, 3);
    }

    #[test]
    fn alter_table_add_and_drop_column_updates_rows() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![ColumnCatalog {
                    name: "id".to_string(),
                    data_type: "INT".to_string(),
                    nullable: false,
            default_value: None,
            auto_increment: false,
                }],
            )
            .expect("table should be created");
        catalog
            .insert_row("default", "users", vec!["1".to_string()])
            .expect("row should be inserted");

        catalog
            .add_column(
                "default",
                "users",
                ColumnCatalog {
                    name: "name".to_string(),
                    data_type: "TEXT".to_string(),
                    nullable: true,
            default_value: None,
            auto_increment: false,
                },
                Some("unknown".to_string()),
            )
            .expect("column should be added");

        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        assert_eq!(table.columns.len(), 2);
        assert_eq!(table.columns[1].default_value.as_deref(), Some("unknown"));
        assert_eq!(table.rows[0].values, vec!["1".to_string(), "unknown".to_string()]);

        catalog
            .drop_column("default", "users", "name")
            .expect("column should be dropped");
        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        assert_eq!(table.columns.len(), 1);
        assert_eq!(table.rows[0].values, vec!["1".to_string()]);
    }

    #[test]
    fn alter_table_set_and_drop_column_default_updates_metadata() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![ColumnCatalog {
                    name: "age".to_string(),
                    data_type: "INT".to_string(),
                    nullable: false,
                    default_value: None,
                    auto_increment: false,
                }],
            )
            .expect("table should be created");

        catalog
            .set_column_default("default", "users", "age", Some("18".to_string()))
            .expect("set default should succeed");
        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        assert_eq!(table.columns[0].default_value.as_deref(), Some("18"));

        catalog
            .set_column_default("default", "users", "age", None)
            .expect("drop default should succeed");
        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        assert_eq!(table.columns[0].default_value, None);
    }

    #[test]
    fn rename_and_drop_table_updates_catalog_membership() {
        let mut catalog = Catalog::bootstrap();
        catalog.create_database("archive");
        catalog
            .create_table(
                "default",
                "users",
                vec![ColumnCatalog {
                    name: "id".to_string(),
                    data_type: "INT".to_string(),
                    nullable: false,
            default_value: None,
            auto_increment: false,
                }],
            )
            .expect("table should be created");
        catalog
            .insert_row("default", "users", vec!["1".to_string()])
            .expect("row should be inserted");

        catalog
            .rename_table("default", "users", "archive", "users_2026")
            .expect("table should be renamed across databases");
        assert!(
            !catalog
                .table_exists("default", "users")
                .expect("source database should exist")
        );
        assert!(
            catalog
                .table_exists("archive", "users_2026")
                .expect("target database should exist")
        );
        let renamed = catalog
            .get_table("archive", "users_2026")
            .expect("renamed table should exist");
        assert_eq!(renamed.name, "users_2026");
        assert_eq!(renamed.rows.len(), 1);

        catalog
            .drop_table("archive", "users_2026")
            .expect("table should be dropped");
        let error = catalog
            .get_table("archive", "users_2026")
            .expect_err("dropped table should be gone");
        assert!(matches!(error, CatalogError::TableNotFound(_)));
    }

    #[test]
    fn rename_column_updates_metadata_and_index_definitions() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .create_index(
                "default",
                "users",
                "idx_users_name",
                vec!["name".to_string()],
                false,
            )
            .expect("index should be created");
        catalog
            .insert_row("default", "users", vec!["1".to_string(), "alice".to_string()])
            .expect("row should be inserted");

        catalog
            .rename_column("default", "users", "name", "full_name")
            .expect("column should be renamed");

        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        assert_eq!(table.columns[1].name, "full_name");
        assert_eq!(table.indexes[0].columns, vec!["full_name".to_string()]);

        let scan = catalog
            .scan_rows("default", "users", Some(&RowPredicate {
                column: "full_name".to_string(),
                operator: PredicateOperator::Eq,
                value: "alice".to_string(),
            }))
            .expect("scan should work with renamed column");
        assert_eq!(scan.rows.len(), 1);
        assert_eq!(scan.rows[0].values[1], "alice");
    }

    #[test]
    fn modify_column_updates_metadata_and_can_rename() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "age".to_string(),
                        data_type: "INT".to_string(),
                        nullable: true,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .create_index(
                "default",
                "users",
                "idx_users_age",
                vec!["age".to_string()],
                false,
            )
            .expect("index should be created");
        catalog
            .insert_row("default", "users", vec!["1".to_string(), "7".to_string()])
            .expect("row should be inserted");

        catalog
            .modify_column(
                "default",
                "users",
                "age",
                ColumnCatalog {
                    name: "years".to_string(),
                    data_type: "BIGINT".to_string(),
                    nullable: false,
            default_value: None,
            auto_increment: false,
                },
            )
            .expect("column should be modified");

        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        assert_eq!(table.columns[1].name, "years");
        assert_eq!(table.columns[1].data_type, "BIGINT");
        assert!(!table.columns[1].nullable);
        assert_eq!(table.indexes[0].columns, vec!["years".to_string()]);
    }

    #[test]
    fn truncate_table_clears_rows_and_resets_indexes() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .create_index(
                "default",
                "users",
                "idx_users_name",
                vec!["name".to_string()],
                false,
            )
            .expect("index should be created");
        catalog
            .insert_row("default", "users", vec!["1".to_string(), "alice".to_string()])
            .expect("row should be inserted");

        catalog
            .truncate_table("default", "users")
            .expect("truncate should succeed");

        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        assert!(table.rows.is_empty());
        assert_eq!(table.next_row_id, 1);
        assert!(table.indexes.iter().all(|index| index.entries.is_empty()));
    }

    #[test]
    fn validate_table_accepts_consistent_index_state() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .create_index(
                "default",
                "users",
                "idx_users_name",
                vec!["name".to_string()],
                false,
            )
            .expect("index should be created");
        catalog
            .insert_row("default", "users", vec!["1".to_string(), "alice".to_string()])
            .expect("row should be inserted");

        catalog
            .validate_table("default", "users")
            .expect("consistent table should validate");
    }

    #[test]
    fn drop_column_rejects_index_dependency() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .create_index(
                "default",
                "users",
                "idx_users_name",
                vec!["name".to_string()],
                false,
            )
            .expect("index should be created");

        let error = catalog
            .drop_column("default", "users", "name")
            .expect_err("drop should reject indexed column");
        assert!(matches!(error, CatalogError::InvalidAlter(_)));
    }

    #[test]
    fn prune_row_versions_removes_obsolete_deleted_versions() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .insert_row_versioned(
                "default",
                "users",
                vec!["1".to_string(), "alice".to_string()],
                1,
            )
            .expect("seed row should be inserted");
        catalog
            .update_rows_versioned(
                "default",
                "users",
                &[RowUpdate {
                    column: "name".to_string(),
                    value: "alicia".to_string(),
                }],
                &[RowPredicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "1".to_string(),
                }],
                3,
            )
            .expect("update should create historical version");

        let removed = catalog.prune_row_versions(3);
        assert_eq!(removed, 1);

        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        assert_eq!(table.rows.len(), 1);
        assert_eq!(table.rows[0].values[1], "alicia");
    }

    #[test]
    fn row_version_chain_follows_previous_version_links() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .insert_row_versioned(
                "default",
                "users",
                vec!["1".to_string(), "alice".to_string()],
                1,
            )
            .expect("seed row should be inserted");
        catalog
            .update_rows_versioned(
                "default",
                "users",
                &[RowUpdate {
                    column: "name".to_string(),
                    value: "alicia".to_string(),
                }],
                &[RowPredicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "1".to_string(),
                }],
                3,
            )
            .expect("update should create a second version");

        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        let latest_row_id = table
            .rows
            .iter()
            .find(|row| row.is_live())
            .map(|row| row.row_id)
            .expect("live row should exist");

        let chain = catalog
            .row_version_chain("default", "users", latest_row_id)
            .expect("chain lookup should succeed")
            .expect("chain should exist");
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].values[1], "alicia");
        assert_eq!(chain[0].previous_version_row_id, Some(chain[1].row_id));
        assert_eq!(chain[1].values[1], "alice");
        assert_eq!(chain[1].previous_version_row_id, None);
    }

    #[test]
    fn index_entries_follow_live_row_ids_after_versioned_update() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .insert_row_versioned(
                "default",
                "users",
                vec!["1".to_string(), "alice".to_string()],
                1,
            )
            .expect("seed row should be inserted");
        catalog
            .create_index(
                "default",
                "users",
                "idx_users_name",
                vec!["name".to_string()],
                false,
            )
            .expect("index should be created");
        catalog
            .update_rows_versioned(
                "default",
                "users",
                &[RowUpdate {
                    column: "name".to_string(),
                    value: "alicia".to_string(),
                }],
                &[RowPredicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "1".to_string(),
                }],
                3,
            )
            .expect("update should create a new row version");

        let table = catalog
            .get_table("default", "users")
            .expect("table should exist");
        let index = table
            .indexes
            .iter()
            .find(|index| index.name == "idx_users_name")
            .expect("index should exist");
        let encoded_key = encode_index_values(["alicia"]);
        assert_eq!(index.entries.get(&encoded_key), Some(&vec![2]));

        let scan = catalog
            .scan_rows_with_access_path(
                "default",
                "users",
                Some(&RowPredicate {
                    column: "name".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "alicia".to_string(),
                }),
            )
            .expect("indexed scan should succeed");
        assert_eq!(
            scan.access_path,
            AccessPath::IndexLookup {
                index_name: "idx_users_name".to_string(),
                used_key_parts: 1,
            }
        );
        assert_eq!(scan.table.rows.len(), 1);
        assert_eq!(scan.table.rows[0].row_id, 2);
    }

    #[test]
    fn create_alter_and_drop_user() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_user("alice", "secret", false)
            .expect("user should be created");
        assert!(catalog.user_exists("alice"));
        assert!(is_mysql_native_password_verifier(
            &catalog
                .get_user("ALICE")
                .expect("user lookup should be case insensitive")
                .password_verifier,
        ));

        catalog
            .alter_user_password("alice", "rotated")
            .expect("password should be updated");
        let old_verifier = catalog
            .get_user("alice")
            .expect("user should exist after password rotation")
            .password_verifier
            .clone();
        catalog
            .alter_user_password("alice", "rotated2")
            .expect("password should be updated again");
        assert_ne!(
            catalog
                .get_user("alice")
                .expect("user should exist")
                .password_verifier,
            old_verifier,
        );

        catalog.drop_user("alice").expect("user should be dropped");
        assert!(!catalog.user_exists("alice"));
    }

    #[test]
    fn create_index_and_use_index_lookup_for_equality_scan() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .insert_row("default", "users", vec!["1".to_string(), "alice".to_string()])
            .expect("first row should be inserted");
        catalog
            .insert_row("default", "users", vec!["2".to_string(), "bob".to_string()])
            .expect("second row should be inserted");
        catalog
            .create_index(
                "default",
                "users",
                "idx_users_name",
                vec!["name".to_string()],
                false,
            )
            .expect("index should be created");

        let scan = catalog
            .scan_rows_with_access_path(
                "default",
                "users",
                Some(&RowPredicate {
                    column: "name".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "bob".to_string(),
                }),
            )
            .expect("indexed scan should succeed");
        assert_eq!(
            scan.access_path,
            AccessPath::IndexLookup {
                index_name: "idx_users_name".to_string(),
                used_key_parts: 1,
            }
        );
        assert_eq!(scan.table.rows.len(), 1);
        assert_eq!(scan.table.rows[0].values[0], "2");
    }

    #[test]
    fn range_predicate_uses_index_range_scan() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![ColumnCatalog {
                    name: "id".to_string(),
                    data_type: "INT".to_string(),
                    nullable: false,
            default_value: None,
            auto_increment: false,
                }],
            )
            .expect("table should be created");
        for value in ["1", "2", "3"] {
            catalog
                .insert_row("default", "users", vec![value.to_string()])
                .expect("row should be inserted");
        }
        catalog
            .create_index(
                "default",
                "users",
                "idx_users_id",
                vec!["id".to_string()],
                false,
            )
            .expect("index should be created");

        let scan = catalog
            .scan_rows_with_access_path(
                "default",
                "users",
                Some(&RowPredicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "2".to_string(),
                }),
            )
            .expect("range scan should succeed");
        assert_eq!(
            scan.access_path,
            AccessPath::IndexRangeScan {
                index_name: "idx_users_id".to_string(),
                used_key_parts: 1,
            }
        );
        assert_eq!(scan.table.rows.len(), 2);
        assert_eq!(scan.table.rows[0].values[0], "2");
        assert_eq!(scan.table.rows[1].values[0], "3");
    }

    #[test]
    fn composite_index_uses_multiple_key_parts_for_and_predicates() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "sessions",
                vec![
                    ColumnCatalog {
                        name: "tenant_id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "user_id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "label".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .insert_row(
                "default",
                "sessions",
                vec!["7".to_string(), "41".to_string(), "other".to_string()],
            )
            .expect("first row should be inserted");
        catalog
            .insert_row(
                "default",
                "sessions",
                vec!["7".to_string(), "42".to_string(), "target".to_string()],
            )
            .expect("second row should be inserted");
        catalog
            .insert_row(
                "default",
                "sessions",
                vec!["8".to_string(), "42".to_string(), "outside".to_string()],
            )
            .expect("third row should be inserted");
        catalog
            .create_index(
                "default",
                "sessions",
                "idx_sessions_tenant_user",
                vec!["tenant_id".to_string(), "user_id".to_string()],
                false,
            )
            .expect("index should be created");

        let scan = catalog
            .scan_rows_with_predicates(
                "default",
                "sessions",
                &[
                    RowPredicate {
                        column: "tenant_id".to_string(),
                        operator: PredicateOperator::Eq,
                        value: "7".to_string(),
                    },
                    RowPredicate {
                        column: "user_id".to_string(),
                        operator: PredicateOperator::Eq,
                        value: "42".to_string(),
                    },
                ],
            )
            .expect("composite indexed scan should succeed");
        assert_eq!(
            scan.access_path,
            AccessPath::IndexLookup {
                index_name: "idx_sessions_tenant_user".to_string(),
                used_key_parts: 2,
            }
        );
        assert_eq!(scan.table.rows.len(), 1);
        assert_eq!(scan.table.rows[0].values[2], "target");
    }

    #[test]
    fn covering_index_scan_projects_required_columns_without_row_fetch() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "sessions",
                vec![
                    ColumnCatalog {
                        name: "tenant_id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "created_at".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "label".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .insert_row(
                "default",
                "sessions",
                vec!["7".to_string(), "100".to_string(), "old".to_string()],
            )
            .expect("first row should be inserted");
        catalog
            .insert_row(
                "default",
                "sessions",
                vec!["7".to_string(), "110".to_string(), "recent".to_string()],
            )
            .expect("second row should be inserted");
        catalog
            .create_index(
                "default",
                "sessions",
                "idx_sessions_tenant_created",
                vec!["tenant_id".to_string(), "created_at".to_string()],
                false,
            )
            .expect("index should be created");

        let scan = catalog
            .scan_rows_with_predicates_and_required_columns(
                "default",
                "sessions",
                &[RowPredicate {
                    column: "tenant_id".to_string(),
                    operator: PredicateOperator::Eq,
                    value: "7".to_string(),
                }],
                &["created_at".to_string(), "tenant_id".to_string()],
            )
            .expect("covering scan should succeed");
        assert!(scan.using_index_only);
        assert_eq!(
            scan.access_path,
            AccessPath::IndexLookup {
                index_name: "idx_sessions_tenant_created".to_string(),
                used_key_parts: 1,
            }
        );
        assert_eq!(scan.table.columns.len(), 2);
        assert_eq!(scan.table.columns[0].name, "created_at");
        assert_eq!(scan.table.columns[1].name, "tenant_id");
        assert_eq!(scan.table.rows.len(), 2);
        assert_eq!(scan.table.rows[0].values, vec!["100".to_string(), "7".to_string()]);
        assert_eq!(scan.table.rows[1].values, vec!["110".to_string(), "7".to_string()]);
    }

    #[test]
    fn scan_rows_supports_like_and_not_like_predicates() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
                        default_value: None,
                        auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: true,
                        default_value: None,
                        auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .insert_row("default", "users", vec!["1".to_string(), "alice".to_string()])
            .expect("first row should be inserted");
        catalog
            .insert_row("default", "users", vec!["2".to_string(), "alina".to_string()])
            .expect("second row should be inserted");
        catalog
            .insert_row("default", "users", vec!["3".to_string(), "bob".to_string()])
            .expect("third row should be inserted");

        let like_scan = catalog
            .scan_rows_with_predicates(
                "default",
                "users",
                &[RowPredicate {
                    column: "name".to_string(),
                    operator: PredicateOperator::Like,
                    value: "ali%".to_string(),
                }],
            )
            .expect("like scan should succeed");
        assert_eq!(like_scan.table.rows.len(), 2);
        assert_eq!(like_scan.table.rows[0].values[1], "alice");
        assert_eq!(like_scan.table.rows[1].values[1], "alina");

        let not_like_scan = catalog
            .scan_rows_with_predicates(
                "default",
                "users",
                &[RowPredicate {
                    column: "name".to_string(),
                    operator: PredicateOperator::NotLike,
                    value: "ali%".to_string(),
                }],
            )
            .expect("not like scan should succeed");
        assert_eq!(not_like_scan.table.rows.len(), 1);
        assert_eq!(not_like_scan.table.rows[0].values[1], "bob");
    }

    #[test]
    fn index_min_max_uses_index_values_with_type_aware_comparison() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![ColumnCatalog {
                    name: "id".to_string(),
                    data_type: "INT".to_string(),
                    nullable: false,
            default_value: None,
            auto_increment: false,
                }],
            )
            .expect("table should be created");
        for value in ["2", "10", "3"] {
            catalog
                .insert_row("default", "users", vec![value.to_string()])
                .expect("row should be inserted");
        }
        catalog
            .create_index(
                "default",
                "users",
                "idx_users_id",
                vec!["id".to_string()],
                false,
            )
            .expect("index should be created");

        let min_value = catalog
            .index_min_max(
                "default",
                "users",
                &[RowPredicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "2".to_string(),
                }],
                "id",
                true,
            )
            .expect("min lookup should succeed")
            .expect("index candidate should exist");
        assert_eq!(min_value.index_name, "idx_users_id");
        assert_eq!(min_value.value.as_deref(), Some("2"));

        let max_value = catalog
            .index_min_max(
                "default",
                "users",
                &[RowPredicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "2".to_string(),
                }],
                "id",
                false,
            )
            .expect("max lookup should succeed")
            .expect("index candidate should exist");
        assert_eq!(max_value.index_name, "idx_users_id");
        assert_eq!(max_value.value.as_deref(), Some("10"));
    }

    #[test]
    fn index_count_counts_matching_live_rows_from_index() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![ColumnCatalog {
                    name: "id".to_string(),
                    data_type: "INT".to_string(),
                    nullable: false,
            default_value: None,
            auto_increment: false,
                }],
            )
            .expect("table should be created");
        for value in ["2", "10", "3"] {
            catalog
                .insert_row("default", "users", vec![value.to_string()])
                .expect("row should be inserted");
        }
        catalog
            .create_index(
                "default",
                "users",
                "idx_users_id",
                vec!["id".to_string()],
                false,
            )
            .expect("index should be created");

        let count = catalog
            .index_count(
                "default",
                "users",
                &[RowPredicate {
                    column: "id".to_string(),
                    operator: PredicateOperator::Gte,
                    value: "3".to_string(),
                }],
                Some("id"),
            )
            .expect("count lookup should succeed")
            .expect("count candidate should exist");
        assert_eq!(count.index_name, "idx_users_id");
        assert_eq!(count.count, 2);
    }

    #[test]
    fn composite_index_uses_eq_prefix_then_range_scan() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "sessions",
                vec![
                    ColumnCatalog {
                        name: "tenant_id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "created_at".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "label".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        for (tenant_id, created_at, label) in [
            ("7", "100", "old"),
            ("7", "110", "recent"),
            ("8", "120", "outside"),
        ] {
            catalog
                .insert_row(
                    "default",
                    "sessions",
                    vec![
                        tenant_id.to_string(),
                        created_at.to_string(),
                        label.to_string(),
                    ],
                )
                .expect("row should be inserted");
        }
        catalog
            .create_index(
                "default",
                "sessions",
                "idx_sessions_tenant_created",
                vec!["tenant_id".to_string(), "created_at".to_string()],
                false,
            )
            .expect("index should be created");

        let scan = catalog
            .scan_rows_with_predicates(
                "default",
                "sessions",
                &[
                    RowPredicate {
                        column: "tenant_id".to_string(),
                        operator: PredicateOperator::Eq,
                        value: "7".to_string(),
                    },
                    RowPredicate {
                        column: "created_at".to_string(),
                        operator: PredicateOperator::Gte,
                        value: "110".to_string(),
                    },
                ],
            )
            .expect("composite range scan should succeed");
        assert_eq!(
            scan.access_path,
            AccessPath::IndexRangeScan {
                index_name: "idx_sessions_tenant_created".to_string(),
                used_key_parts: 2,
            }
        );
        assert_eq!(scan.table.rows.len(), 1);
        assert_eq!(scan.table.rows[0].values[2], "recent");
    }

    #[test]
    fn unique_index_rejects_duplicate_insert() {
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![ColumnCatalog {
                    name: "email".to_string(),
                    data_type: "TEXT".to_string(),
                    nullable: false,
            default_value: None,
            auto_increment: false,
                }],
            )
            .expect("table should be created");
        catalog
            .create_index(
                "default",
                "users",
                "uk_users_email",
                vec!["email".to_string()],
                true,
            )
            .expect("unique index should be created");
        catalog
            .insert_row("default", "users", vec!["alice@example.com".to_string()])
            .expect("first row should be inserted");

        let error = catalog
            .insert_row("default", "users", vec!["alice@example.com".to_string()])
            .expect_err("duplicate unique key should be rejected");
        assert!(matches!(
            error,
            super::CatalogError::UniqueIndexViolation(name) if name == "uk_users_email"
        ));
    }

    #[test]
    fn get_table_lazy_loads_rows_from_heap_when_catalog_rows_are_unloaded() {
        let dir = temp_dir("lazy-load");
        fs::create_dir_all(&dir).expect("temp dir should be created");
        let heap_path = dir.join("default.users.heap");
        let mut heap = TableHeap::open(&heap_path, 4).expect("heap should open");
        heap.insert_row(&Row::new(1, vec!["1".to_string(), "alice".to_string()], 1, None))
            .expect("first row should insert");
        heap.insert_row(&Row::new(2, vec!["2".to_string(), "bob".to_string()], 2, None))
            .expect("second row should insert");
        heap.flush_all().expect("heap should flush");

        let mut catalog = Catalog::bootstrap();
        catalog.attach_data_dir(&dir, false);
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
                        default_value: None,
                        auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: true,
                        default_value: None,
                        auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog.attach_data_dir(&dir, true);

        let table = catalog.get_table("default", "users").expect("table should lazy load");
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.rows[0].values, vec!["1", "alice"]);
        assert_eq!(table.rows[1].values, vec!["2", "bob"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn materialize_then_compact_unloads_heap_backed_rows_again() {
        let dir = temp_dir("compact");
        fs::create_dir_all(&dir).expect("temp dir should be created");
        let heap_path = dir.join("default.users.heap");
        let mut heap = TableHeap::open(&heap_path, 4).expect("heap should open");
        heap.insert_row(&Row::new(7, vec!["7".to_string(), "carol".to_string()], 1, None))
            .expect("row should insert");
        heap.flush_all().expect("heap should flush");

        let mut catalog = Catalog::bootstrap();
        catalog.attach_data_dir(&dir, false);
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
                        default_value: None,
                        auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: true,
                        default_value: None,
                        auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog.attach_data_dir(&dir, true);

        let materialized = catalog.materialize_all_rows().expect("catalog should materialize");
        let table = materialized.get_table("default", "users").expect("table should exist");
        assert_eq!(table.rows.len(), 1);
        assert_eq!(table.rows[0].row_id, 7);

        let mut compacted = materialized.clone();
        compacted.attach_data_dir(&dir, true);
        compacted.compact_heap_backed_rows();
        let internal = compacted
            .databases
            .get("default")
            .and_then(|db| db.tables.get("users"))
            .expect("table should remain in catalog");
        assert!(!internal.rows_loaded);
        assert!(internal.rows.is_empty());
        let _ = fs::remove_dir_all(dir);
    }
}
