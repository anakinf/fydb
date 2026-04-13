//! Per-table page-based data persistence backed by the `TableHeap` infrastructure.
//!
//! Each table's row data is stored in a separate `{schema}.{table}.heap` file under
//! `data_dir`.  The data is stored in 4 KB slotted pages managed by `Pager` and
//! `BufferPool`, providing true page-level persistence instead of flat binary files.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use fydb_storage::{Catalog, Row, TableHeap};

/// Default buffer-pool capacity in pages per open heap.
const HEAP_BUFFER_POOL_CAPACITY: usize = 64;

/// Manages per-table heap files backed by page-based storage.
pub struct DataStore {
    data_dir: PathBuf,
}

impl DataStore {
    /// Open (or create) the data directory.
    pub fn new(data_dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&data_dir)
            .with_context(|| format!("failed to create data directory {}", data_dir.display()))?;
        Ok(Self { data_dir })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn table_path(&self, schema: &str, table: &str) -> PathBuf {
        self.data_dir.join(format!("{}.{}.heap", schema, table))
    }

    /// Write all rows of a single table to its heap file (full rewrite via temp + rename).
    pub fn persist_table(&self, schema: &str, table: &str, rows: &[Row]) -> Result<()> {
        let path = self.table_path(schema, table);
        let temp_path = path.with_extension("heap.tmp");

        // Write into a temp heap, then rename for atomicity.
        {
            // Remove stale temp file if it exists.
            let _ = fs::remove_file(&temp_path);
            let mut heap = TableHeap::open(&temp_path, HEAP_BUFFER_POOL_CAPACITY)
                .with_context(|| format!("failed to open temp heap {}", temp_path.display()))?;
            for row in rows {
                heap.insert_row(row)
                    .with_context(|| format!("failed to insert row into heap for {}.{}", schema, table))?;
            }
            heap.flush_all()
                .with_context(|| format!("failed to flush heap for {}.{}", schema, table))?;
        }

        fs::rename(&temp_path, &path).with_context(|| {
            format!(
                "failed to rename heap file {} -> {}",
                temp_path.display(),
                path.display()
            )
        })?;
        sync_parent_dir(&path)?;
        Ok(())
    }

    /// Load rows from a per-table heap file.  Returns `None` if the file does not exist.
    pub fn load_table(&self, schema: &str, table: &str) -> Result<Option<Vec<Row>>> {
        let path = self.table_path(schema, table);
        if !path.exists() {
            return Ok(None);
        }
        let mut heap = TableHeap::open(&path, HEAP_BUFFER_POOL_CAPACITY)
            .with_context(|| format!("failed to open heap file {}", path.display()))?;
        let page_count = heap.page_count()
            .with_context(|| format!("failed to read page count for {}", path.display()))?;
        let mut rows = Vec::new();
        for page_id in 0..page_count {
            let slot_rows = heap.read_all_rows_in_page(page_id)
                .with_context(|| format!("failed to read page {} from {}", page_id, path.display()))?;
            rows.extend(slot_rows);
        }
        Ok(Some(rows))
    }

    /// Remove a table's heap file (e.g. after DROP TABLE).
    pub fn remove_table(&self, schema: &str, table: &str) -> Result<()> {
        let path = self.table_path(schema, table);
        if path.exists() {
            fs::remove_file(&path)
                .with_context(|| format!("failed to remove heap file {}", path.display()))?;
        }
        Ok(())
    }

    /// Write all tables across all databases to their heap files.
    pub fn persist_all_tables(&self, catalog: &Catalog) -> Result<()> {
        for (db_name, db) in catalog.database_entries() {
            for (table_name, table) in &db.tables {
                self.persist_table(db_name, table_name, &table.rows)?;
            }
        }
        Ok(())
    }

    /// Load row data from heap files into the in-memory catalog.
    /// Only tables that have heap files will be updated; others keep their TOML rows.
    /// Returns the number of tables loaded from heap files.
    pub fn load_all_tables(&self, catalog: &mut Catalog) -> Result<usize> {
        let mut loaded = 0_usize;
        let schemas: Vec<String> = catalog.list_databases_owned();
        for schema in &schemas {
            let table_names: Vec<String> = catalog
                .list_table_names(schema)
                .unwrap_or_default()
                .into_iter()
                .map(String::from)
                .collect();
            for table_name in &table_names {
                if let Some(rows) = self.load_table(schema, table_name)? {
                    catalog.replace_table_rows(schema, table_name, rows);
                    loaded += 1;
                }
            }
        }
        Ok(loaded)
    }
}

fn sync_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if parent.exists() {
            let dir = fs::File::open(parent)?;
            dir.sync_all()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use fydb_storage::Row;

    use super::DataStore;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should work")
            .as_nanos();
        std::env::temp_dir().join(format!("fydb-ds-{name}-{unique}"))
    }

    #[test]
    fn round_trip_persist_and_load() {
        let dir = temp_dir("round-trip");
        let ds = DataStore::new(dir.clone()).expect("data store should open");
        let rows = vec![
            Row::new(1, vec!["alice".to_string(), "30".to_string()], 1, None),
            Row::new(2, vec!["bob".to_string(), "25".to_string()], 2, None),
        ];
        ds.persist_table("db", "users", &rows)
            .expect("persist should succeed");
        let loaded = ds
            .load_table("db", "users")
            .expect("load should succeed")
            .expect("data file should exist");
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].values, vec!["alice", "30"]);
        assert_eq!(loaded[1].values, vec!["bob", "25"]);
        assert_eq!(loaded[0].row_id, 1);
        assert_eq!(loaded[1].row_id, 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn load_missing_table_returns_none() {
        let dir = temp_dir("no-file");
        let ds = DataStore::new(dir.clone()).expect("data store should open");
        let result = ds
            .load_table("db", "nonexistent")
            .expect("load should succeed");
        assert!(result.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn remove_table_deletes_file() {
        let dir = temp_dir("remove");
        let ds = DataStore::new(dir.clone()).expect("data store should open");
        ds.persist_table("db", "t", &[Row::new(1, vec!["x".to_string()], 1, None)])
            .expect("persist should succeed");
        assert!(ds
            .load_table("db", "t")
            .expect("load should succeed")
            .is_some());
        ds.remove_table("db", "t").expect("remove should succeed");
        assert!(ds
            .load_table("db", "t")
            .expect("load after remove")
            .is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn persist_empty_table_produces_empty_file() {
        let dir = temp_dir("empty");
        let ds = DataStore::new(dir.clone()).expect("data store should open");
        ds.persist_table("db", "empty_t", &[])
            .expect("persist empty should succeed");
        let loaded = ds
            .load_table("db", "empty_t")
            .expect("load should succeed")
            .expect("data file should exist");
        assert!(loaded.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
