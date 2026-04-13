use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{FydbError, Result};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ServerConfig {
    pub bind_host: String,
    pub port: u16,
    pub server_version: String,
    pub connect_timeout_ms: u64,
    pub lock_wait_timeout_ms: u64,
    pub idle_timeout_ms: u64,
    pub read_timeout_ms: u64,
    pub tls_enabled: bool,
    pub tls_cert_path: String,
    pub tls_key_path: String,
    pub catalog_snapshot_path: String,
    pub redo_log_path: String,
    pub undo_log_path: String,
    pub backup_root_path: String,
    pub data_dir: String,
    pub checkpoint_after_transactions: u64,
    pub slow_query_threshold_ms: u64,
    pub max_connections: u64,
    pub default_time_zone: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_host: "0.0.0.0".to_string(),
            port: 3306,
            server_version: "5.7.0-fydb-0.1".to_string(),
            connect_timeout_ms: 5_000,
            lock_wait_timeout_ms: 3_000,
            idle_timeout_ms: 28_800_000, // 8 hours
            read_timeout_ms: 30_000,     // 30 seconds
            tls_enabled: false,
            tls_cert_path: String::new(),
            tls_key_path: String::new(),
            catalog_snapshot_path: "./var/catalog.toml".to_string(),
            redo_log_path: "./var/redo.log".to_string(),
            undo_log_path: "./var/undo.log".to_string(),
            backup_root_path: "./var/backups".to_string(),
            data_dir: "./var/data".to_string(),
            checkpoint_after_transactions: 8,
            slow_query_threshold_ms: 1_000,
            max_connections: 100,
            default_time_zone: "+08:00".to_string(),
        }
    }
}

impl ServerConfig {
    pub fn load_from_path(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let raw = fs::read_to_string(path)?;
        toml::from_str(&raw)
            .map_err(|error| FydbError::Config(format!("failed to parse {}: {error}", path.display())))
    }

    pub fn apply_overrides(&mut self, bind_host: Option<String>, port: Option<u16>) {
        if let Some(bind_host) = bind_host {
            self.bind_host = bind_host;
        }

        if let Some(port) = port {
            self.port = port;
        }
    }

    pub fn server_addr(&self) -> Result<SocketAddr> {
        let addr = format!("{}:{}", self.bind_host, self.port);
        addr.parse()
            .map_err(|error| FydbError::Config(format!("invalid bind address {addr}: {error}")))
    }

    pub fn catalog_snapshot_path(&self) -> PathBuf {
        PathBuf::from(&self.catalog_snapshot_path)
    }

    pub fn redo_log_path(&self) -> PathBuf {
        PathBuf::from(&self.redo_log_path)
    }

    pub fn undo_log_path(&self) -> PathBuf {
        PathBuf::from(&self.undo_log_path)
    }

    pub fn backup_root_path(&self) -> PathBuf {
        PathBuf::from(&self.backup_root_path)
    }

    pub fn data_dir(&self) -> PathBuf {
        PathBuf::from(&self.data_dir)
    }

    pub fn connect_timeout_ms(&self) -> u64 {
        self.connect_timeout_ms.max(1)
    }

    pub fn checkpoint_after_transactions(&self) -> u64 {
        self.checkpoint_after_transactions.max(1)
    }

    pub fn lock_wait_timeout_ms(&self) -> u64 {
        self.lock_wait_timeout_ms.max(1)
    }

    pub fn idle_timeout_ms(&self) -> u64 {
        self.idle_timeout_ms.max(1)
    }

    pub fn read_timeout_ms(&self) -> u64 {
        self.read_timeout_ms.max(1)
    }

    pub fn slow_query_threshold_ms(&self) -> u64 {
        self.slow_query_threshold_ms
    }

    pub fn max_connections(&self) -> u64 {
        self.max_connections.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::ServerConfig;

    #[test]
    fn default_config_uses_bootstrap_port() {
        let config = ServerConfig::default();
        assert_eq!(config.port, 3306);
        assert_eq!(config.server_version, "5.7.0-fydb-0.1");
        assert_eq!(config.lock_wait_timeout_ms, 3_000);
        assert_eq!(config.catalog_snapshot_path, "./var/catalog.toml");
        assert_eq!(config.redo_log_path, "./var/redo.log");
        assert_eq!(config.undo_log_path, "./var/undo.log");
        assert_eq!(config.backup_root_path, "./var/backups");
        assert_eq!(config.checkpoint_after_transactions, 8);
    }
}
