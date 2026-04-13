use std::{
    fs,
    io::ErrorKind,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use fydb_storage::Catalog;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogCheckpoint {
    #[serde(default = "default_format_version")]
    pub format_version: u32,
    #[serde(default)]
    pub created_at_unix_ms: u64,
    #[serde(default = "default_log_epoch")]
    pub log_epoch: u64,
    pub last_applied_transaction_id: u64,
    pub catalog: Catalog,
}

const CURRENT_CATALOG_FORMAT_VERSION: u32 = 3;

fn default_format_version() -> u32 {
    CURRENT_CATALOG_FORMAT_VERSION
}

fn default_log_epoch() -> u64 {
    1
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn new_catalog_checkpoint(
    last_applied_transaction_id: u64,
    catalog: Catalog,
) -> CatalogCheckpoint {
    new_catalog_checkpoint_with_log_epoch(
        last_applied_transaction_id,
        default_log_epoch(),
        catalog,
    )
}

pub fn new_catalog_checkpoint_with_log_epoch(
    last_applied_transaction_id: u64,
    log_epoch: u64,
    catalog: Catalog,
) -> CatalogCheckpoint {
    CatalogCheckpoint {
        format_version: CURRENT_CATALOG_FORMAT_VERSION,
        created_at_unix_ms: current_unix_ms(),
        log_epoch: log_epoch.max(1),
        last_applied_transaction_id,
        catalog,
    }
}

pub fn load_catalog_checkpoint(snapshot_path: &Path) -> Result<CatalogCheckpoint> {
    match fs::read_to_string(snapshot_path) {
        Ok(raw) => parse_checkpoint(&raw, snapshot_path),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(CatalogCheckpoint {
            format_version: CURRENT_CATALOG_FORMAT_VERSION,
            created_at_unix_ms: 0,
            log_epoch: default_log_epoch(),
            last_applied_transaction_id: 0,
            catalog: Catalog::bootstrap(),
        }),
        Err(error) => Err(error)
            .with_context(|| format!("failed to read catalog snapshot {}", snapshot_path.display())),
    }
}

pub fn save_catalog_checkpoint(snapshot_path: &Path, checkpoint: &CatalogCheckpoint) -> Result<()> {
    ensure_parent_dir(snapshot_path)?;
    let serialized = toml::to_string_pretty(checkpoint).context("failed to serialize catalog checkpoint")?;
    let temp_path = temp_snapshot_path(snapshot_path);
    let mut file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&temp_path)
        .with_context(|| format!("failed to open catalog snapshot {}", temp_path.display()))?;
    file.write_all(serialized.as_bytes())
        .with_context(|| format!("failed to write catalog snapshot {}", temp_path.display()))?;
    file.flush()
        .with_context(|| format!("failed to flush catalog snapshot {}", temp_path.display()))?;
    file.sync_all()
        .with_context(|| format!("failed to sync catalog snapshot {}", temp_path.display()))?;
    fs::rename(&temp_path, snapshot_path).with_context(|| {
        format!(
            "failed to move catalog snapshot {} into place at {}",
            temp_path.display(),
            snapshot_path.display()
        )
    })?;
    sync_parent_dir(snapshot_path)?;
    Ok(())
}

fn ensure_parent_dir(snapshot_path: &Path) -> Result<()> {
    if let Some(parent) = snapshot_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create snapshot directory {}", parent.display()))?;
    }
    Ok(())
}

fn temp_snapshot_path(snapshot_path: &Path) -> PathBuf {
    let mut temp = snapshot_path.as_os_str().to_os_string();
    temp.push(".tmp");
    PathBuf::from(temp)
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

fn parse_checkpoint(raw: &str, snapshot_path: &Path) -> Result<CatalogCheckpoint> {
    if let Ok(checkpoint) = toml::from_str::<CatalogCheckpoint>(raw) {
        return Ok(checkpoint);
    }

    let catalog = toml::from_str::<Catalog>(raw).with_context(|| {
        format!(
            "failed to parse catalog snapshot {} as checkpoint or legacy catalog",
            snapshot_path.display()
        )
    })?;
    Ok(CatalogCheckpoint {
        format_version: 1,
        created_at_unix_ms: 0,
        log_epoch: default_log_epoch(),
        last_applied_transaction_id: 0,
        catalog,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    use fydb_storage::ColumnCatalog;

    use super::{load_catalog_checkpoint, new_catalog_checkpoint, save_catalog_checkpoint};

    #[test]
    fn save_and_load_catalog_snapshot() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after unix epoch")
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("fydb-catalog-test-{unique}"));
        let snapshot_path = temp_dir.join("catalog.toml");

        let mut catalog = fydb_storage::Catalog::bootstrap();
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

        save_catalog_checkpoint(
            &snapshot_path,
            &new_catalog_checkpoint(7, catalog.clone()),
        )
        .expect("snapshot should be saved");
        let loaded = load_catalog_checkpoint(&snapshot_path).expect("snapshot should load");
        assert_eq!(loaded.format_version, 3);
        assert!(loaded.created_at_unix_ms > 0);
        assert_eq!(loaded.log_epoch, 1);
        assert_eq!(loaded.last_applied_transaction_id, 7);
        assert_eq!(loaded.catalog, catalog);

        let _ = fs::remove_dir_all(temp_dir);
    }
}
