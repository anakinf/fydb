//! Basic binary log (binlog) for replication.
//!
//! Captures logical mutations as binlog events that can be streamed to replicas.
//! The binlog is a sequential, append-only log of committed mutations with
//! GTID (Global Transaction ID) tracking.

use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use tokio::sync::broadcast;

/// A single binlog event.
#[derive(Debug, Clone)]
pub struct BinlogEvent {
    /// Monotonically increasing position in the binlog file.
    pub position: u64,
    /// GTID for this transaction.
    pub gtid: String,
    /// Timestamp of the event (seconds since epoch).
    pub timestamp: u64,
    /// The SQL statement or mutation description.
    pub statement: String,
    /// Transaction ID from the engine.
    pub transaction_id: u64,
}

/// Manages binary log writes and reads.
pub struct Binlog {
    path: PathBuf,
    next_position: AtomicU64,
    next_gtid_seq: AtomicU64,
    server_uuid: String,
    event_tx: broadcast::Sender<BinlogEvent>,
}

impl Binlog {
    /// Open or create a binlog file.
    pub fn open(path: PathBuf, server_uuid: String) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let next_position = if path.exists() {
            let meta = fs::metadata(&path)?;
            meta.len()
        } else {
            // Create the file
            File::create(&path)?;
            0
        };
        // Count existing events to initialize GTID sequence
        let next_gtid_seq = if next_position > 0 {
            let events = Self::read_events_static(&path)?;
            events.len() as u64 + 1
        } else {
            1
        };
        Ok(Self {
            path,
            next_position: AtomicU64::new(next_position),
            next_gtid_seq: AtomicU64::new(next_gtid_seq),
            server_uuid,
            event_tx: broadcast::channel(1024).0,
        })
    }

    /// Append a committed transaction as a binlog event.
    pub fn append(&self, transaction_id: u64, statement: &str) -> Result<BinlogEvent> {
        let position = self.next_position.load(Ordering::SeqCst);
        let seq = self.next_gtid_seq.fetch_add(1, Ordering::SeqCst);
        let gtid = format!("{}:{}", self.server_uuid, seq);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let event = BinlogEvent {
            position,
            gtid: gtid.clone(),
            timestamp,
            statement: statement.to_string(),
            transaction_id,
        };

        // Serialize: [4-byte len][payload]
        // Payload: position(8) + txn_id(8) + timestamp(8) + gtid_len(2) + gtid + stmt_len(4) + stmt
        let gtid_bytes = gtid.as_bytes();
        let stmt_bytes = statement.as_bytes();
        let payload_len = 8 + 8 + 8 + 2 + gtid_bytes.len() + 4 + stmt_bytes.len();
        let mut buf = Vec::with_capacity(4 + payload_len);
        buf.extend_from_slice(&(payload_len as u32).to_le_bytes());
        buf.extend_from_slice(&position.to_le_bytes());
        buf.extend_from_slice(&transaction_id.to_le_bytes());
        buf.extend_from_slice(&timestamp.to_le_bytes());
        buf.extend_from_slice(&(gtid_bytes.len() as u16).to_le_bytes());
        buf.extend_from_slice(gtid_bytes);
        buf.extend_from_slice(&(stmt_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(stmt_bytes);

        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("failed to open binlog {}", self.path.display()))?;
        let mut writer = BufWriter::new(file);
        writer.write_all(&buf)?;
        writer.flush()?;

        self.next_position.store(position + 4 + payload_len as u64, Ordering::SeqCst);
        // Broadcast to any connected replicas; ignore if no receivers.
        let _ = self.event_tx.send(event.clone());
        Ok(event)
    }

    /// Current binlog position (file offset).
    pub fn position(&self) -> u64 {
        self.next_position.load(Ordering::SeqCst)
    }

    /// Current binlog file name.
    pub fn file_name(&self) -> String {
        self.path.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    /// Server UUID.
    pub fn server_uuid(&self) -> &str {
        &self.server_uuid
    }

    /// Read all events from the binlog file.
    pub fn read_events(&self) -> Result<Vec<BinlogEvent>> {
        Self::read_events_static(&self.path)
    }

    /// Read events starting from a specific position.
    pub fn read_events_from(&self, start_position: u64) -> Result<Vec<BinlogEvent>> {
        let all = self.read_events()?;
        Ok(all.into_iter().filter(|e| e.position >= start_position).collect())
    }

    fn read_events_static(path: &Path) -> Result<Vec<BinlogEvent>> {
        if !path.exists() {
            return Ok(Vec::new());
        }
        let file = File::open(path)?;
        let mut reader = BufReader::new(file);
        let mut events = Vec::new();
        let mut len_buf = [0u8; 4];
        loop {
            match reader.read_exact(&mut len_buf) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e.into()),
            }
            let payload_len = u32::from_le_bytes(len_buf) as usize;
            let mut payload = vec![0u8; payload_len];
            reader.read_exact(&mut payload)?;
            let mut cursor = 0;
            let position = u64::from_le_bytes(payload[cursor..cursor + 8].try_into().unwrap());
            cursor += 8;
            let transaction_id = u64::from_le_bytes(payload[cursor..cursor + 8].try_into().unwrap());
            cursor += 8;
            let timestamp = u64::from_le_bytes(payload[cursor..cursor + 8].try_into().unwrap());
            cursor += 8;
            let gtid_len = u16::from_le_bytes(payload[cursor..cursor + 2].try_into().unwrap()) as usize;
            cursor += 2;
            let gtid = String::from_utf8_lossy(&payload[cursor..cursor + gtid_len]).to_string();
            cursor += gtid_len;
            let stmt_len = u32::from_le_bytes(payload[cursor..cursor + 4].try_into().unwrap()) as usize;
            cursor += 4;
            let statement = String::from_utf8_lossy(&payload[cursor..cursor + stmt_len]).to_string();

            events.push(BinlogEvent {
                position,
                gtid,
                timestamp,
                statement,
                transaction_id,
            });
        }
        Ok(events)
    }

    /// Reset/truncate the binlog (e.g. after RESET MASTER).
    pub fn reset(&self) -> Result<()> {
        File::create(&self.path)?;
        self.next_position.store(0, Ordering::SeqCst);
        self.next_gtid_seq.store(1, Ordering::SeqCst);
        Ok(())
    }

    /// Subscribe to live binlog events for replication streaming.
    pub fn subscribe(&self) -> broadcast::Receiver<BinlogEvent> {
        self.event_tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};
    use super::Binlog;

    fn temp_path(name: &str) -> std::path::PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock ok")
            .as_nanos();
        std::env::temp_dir().join(format!("fydb-binlog-{name}-{unique}.bin"))
    }

    #[test]
    fn binlog_append_and_read() {
        let path = temp_path("basic");
        let binlog = Binlog::open(path.clone(), "test-uuid-1".to_string()).unwrap();
        binlog.append(1, "INSERT INTO t VALUES (1)").unwrap();
        binlog.append(2, "UPDATE t SET x = 2").unwrap();
        let events = binlog.read_events().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].gtid, "test-uuid-1:1");
        assert_eq!(events[1].gtid, "test-uuid-1:2");
        assert_eq!(events[0].statement, "INSERT INTO t VALUES (1)");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn binlog_read_from_position() {
        let path = temp_path("position");
        let binlog = Binlog::open(path.clone(), "test-uuid-2".to_string()).unwrap();
        let e1 = binlog.append(1, "stmt1").unwrap();
        let e2 = binlog.append(2, "stmt2").unwrap();
        let events = binlog.read_events_from(e2.position).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].statement, "stmt2");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn binlog_reset_clears_events() {
        let path = temp_path("reset");
        let binlog = Binlog::open(path.clone(), "test-uuid-3".to_string()).unwrap();
        binlog.append(1, "stmt1").unwrap();
        binlog.reset().unwrap();
        let events = binlog.read_events().unwrap();
        assert!(events.is_empty());
        assert_eq!(binlog.position(), 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn binlog_survives_reopen() {
        let path = temp_path("reopen");
        {
            let binlog = Binlog::open(path.clone(), "test-uuid-4".to_string()).unwrap();
            binlog.append(1, "stmt1").unwrap();
            binlog.append(2, "stmt2").unwrap();
        }
        let binlog2 = Binlog::open(path.clone(), "test-uuid-4".to_string()).unwrap();
        let events = binlog2.read_events().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].gtid, "test-uuid-4:1");
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn binlog_broadcast_delivers_events() {
        let path = temp_path("broadcast");
        let binlog = Binlog::open(path.clone(), "test-uuid-5".to_string()).unwrap();
        let mut rx = binlog.subscribe();
        binlog.append(1, "INSERT INTO t VALUES (1)").unwrap();
        let event = rx.recv().await.unwrap();
        assert_eq!(event.gtid, "test-uuid-5:1");
        assert_eq!(event.statement, "INSERT INTO t VALUES (1)");
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn binlog_broadcast_multiple_subscribers() {
        let path = temp_path("multi-sub");
        let binlog = Binlog::open(path.clone(), "test-uuid-6".to_string()).unwrap();
        let mut rx1 = binlog.subscribe();
        let mut rx2 = binlog.subscribe();
        binlog.append(1, "stmt1").unwrap();
        let e1 = rx1.recv().await.unwrap();
        let e2 = rx2.recv().await.unwrap();
        assert_eq!(e1.statement, "stmt1");
        assert_eq!(e2.statement, "stmt1");
        let _ = std::fs::remove_file(path);
    }
}
