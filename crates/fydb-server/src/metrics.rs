//! Observability: metrics collection and Prometheus-format export.
//!
//! Provides `MetricsRegistry` that collects counters and gauges from the engine,
//! and exports them in Prometheus text exposition format via `SHOW METRICS` SQL
//! or an HTTP /metrics endpoint.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

/// A single metric value.
#[derive(Debug, Clone)]
pub enum MetricValue {
    Counter(u64),
    Gauge(i64),
    Histogram { count: u64, sum: f64, buckets: Vec<(f64, u64)> },
}

/// Central metrics registry.
pub struct MetricsRegistry {
    // Counters
    pub queries_total: AtomicU64,
    pub slow_queries_total: AtomicU64,
    pub connections_total: AtomicU64,
    pub connections_rejected: AtomicU64,
    pub auth_failures: AtomicU64,
    pub transactions_committed: AtomicU64,
    pub transactions_rolled_back: AtomicU64,
    pub rows_inserted: AtomicU64,
    pub rows_updated: AtomicU64,
    pub rows_deleted: AtomicU64,
    pub rows_read: AtomicU64,
    pub bytes_received: AtomicU64,
    pub bytes_sent: AtomicU64,
    pub checkpoint_count: AtomicU64,
    pub redo_records_written: AtomicU64,
    pub lock_waits: AtomicU64,
    pub deadlocks_detected: AtomicU64,

    // Gauges
    pub active_connections: AtomicI64,
    pub active_transactions: AtomicI64,
    pub buffer_pool_pages: AtomicI64,
    pub buffer_pool_dirty: AtomicI64,

    // Query latency histogram
    pub query_latency_us: Mutex<LatencyHistogram>,

    // Start time for uptime
    pub start_time: Instant,
}

/// Simple latency histogram with predefined buckets (in microseconds).
pub struct LatencyHistogram {
    buckets: Vec<(f64, u64)>,
    count: u64,
    sum: f64,
}

impl LatencyHistogram {
    pub fn new() -> Self {
        Self {
            // 100us, 500us, 1ms, 5ms, 10ms, 50ms, 100ms, 500ms, 1s, 5s, 10s
            buckets: vec![
                (100.0, 0),
                (500.0, 0),
                (1000.0, 0),
                (5000.0, 0),
                (10_000.0, 0),
                (50_000.0, 0),
                (100_000.0, 0),
                (500_000.0, 0),
                (1_000_000.0, 0),
                (5_000_000.0, 0),
                (10_000_000.0, 0),
            ],
            count: 0,
            sum: 0.0,
        }
    }

    pub fn observe(&mut self, value_us: f64) {
        self.count += 1;
        self.sum += value_us;
        for (bound, count) in &mut self.buckets {
            if value_us <= *bound {
                *count += 1;
            }
        }
    }
}

impl Default for LatencyHistogram {
    fn default() -> Self {
        Self::new()
    }
}

impl MetricsRegistry {
    pub fn new() -> Self {
        Self {
            queries_total: AtomicU64::new(0),
            slow_queries_total: AtomicU64::new(0),
            connections_total: AtomicU64::new(0),
            connections_rejected: AtomicU64::new(0),
            auth_failures: AtomicU64::new(0),
            transactions_committed: AtomicU64::new(0),
            transactions_rolled_back: AtomicU64::new(0),
            rows_inserted: AtomicU64::new(0),
            rows_updated: AtomicU64::new(0),
            rows_deleted: AtomicU64::new(0),
            rows_read: AtomicU64::new(0),
            bytes_received: AtomicU64::new(0),
            bytes_sent: AtomicU64::new(0),
            checkpoint_count: AtomicU64::new(0),
            redo_records_written: AtomicU64::new(0),
            lock_waits: AtomicU64::new(0),
            deadlocks_detected: AtomicU64::new(0),
            active_connections: AtomicI64::new(0),
            active_transactions: AtomicI64::new(0),
            buffer_pool_pages: AtomicI64::new(0),
            buffer_pool_dirty: AtomicI64::new(0),
            query_latency_us: Mutex::new(LatencyHistogram::new()),
            start_time: Instant::now(),
        }
    }

    /// Export all metrics as Prometheus text exposition format.
    pub fn export_prometheus(&self) -> String {
        let mut lines = Vec::new();
        let uptime = self.start_time.elapsed().as_secs();

        macro_rules! counter {
            ($name:expr, $help:expr, $val:expr) => {
                lines.push(format!("# HELP {} {}", $name, $help));
                lines.push(format!("# TYPE {} counter", $name));
                lines.push(format!("{} {}", $name, $val.load(Ordering::Relaxed)));
            };
        }
        macro_rules! gauge {
            ($name:expr, $help:expr, $val:expr) => {
                lines.push(format!("# HELP {} {}", $name, $help));
                lines.push(format!("# TYPE {} gauge", $name));
                lines.push(format!("{} {}", $name, $val.load(Ordering::Relaxed)));
            };
        }

        lines.push("# HELP fydb_uptime_seconds Server uptime in seconds".to_string());
        lines.push("# TYPE fydb_uptime_seconds gauge".to_string());
        lines.push(format!("fydb_uptime_seconds {uptime}"));

        counter!("fydb_queries_total", "Total queries executed", self.queries_total);
        counter!("fydb_slow_queries_total", "Total slow queries", self.slow_queries_total);
        counter!("fydb_connections_total", "Total connections received", self.connections_total);
        counter!("fydb_connections_rejected_total", "Connections rejected", self.connections_rejected);
        counter!("fydb_auth_failures_total", "Authentication failures", self.auth_failures);
        counter!("fydb_transactions_committed_total", "Committed transactions", self.transactions_committed);
        counter!("fydb_transactions_rolledback_total", "Rolled back transactions", self.transactions_rolled_back);
        counter!("fydb_rows_inserted_total", "Total rows inserted", self.rows_inserted);
        counter!("fydb_rows_updated_total", "Total rows updated", self.rows_updated);
        counter!("fydb_rows_deleted_total", "Total rows deleted", self.rows_deleted);
        counter!("fydb_rows_read_total", "Total rows read", self.rows_read);
        counter!("fydb_bytes_received_total", "Total bytes received", self.bytes_received);
        counter!("fydb_bytes_sent_total", "Total bytes sent", self.bytes_sent);
        counter!("fydb_checkpoint_total", "Total checkpoints", self.checkpoint_count);
        counter!("fydb_redo_records_total", "Total redo records written", self.redo_records_written);
        counter!("fydb_lock_waits_total", "Total lock waits", self.lock_waits);
        counter!("fydb_deadlocks_total", "Total deadlocks detected", self.deadlocks_detected);

        gauge!("fydb_active_connections", "Currently active connections", self.active_connections);
        gauge!("fydb_active_transactions", "Currently active transactions", self.active_transactions);
        gauge!("fydb_buffer_pool_pages", "Buffer pool total pages", self.buffer_pool_pages);
        gauge!("fydb_buffer_pool_dirty", "Buffer pool dirty pages", self.buffer_pool_dirty);

        // Histogram
        if let Ok(hist) = self.query_latency_us.lock() {
            lines.push("# HELP fydb_query_duration_microseconds Query latency histogram".to_string());
            lines.push("# TYPE fydb_query_duration_microseconds histogram".to_string());
            for (bound, count) in &hist.buckets {
                lines.push(format!("fydb_query_duration_microseconds_bucket{{le=\"{bound}\"}} {count}"));
            }
            lines.push(format!("fydb_query_duration_microseconds_bucket{{le=\"+Inf\"}} {}", hist.count));
            lines.push(format!("fydb_query_duration_microseconds_sum {}", hist.sum));
            lines.push(format!("fydb_query_duration_microseconds_count {}", hist.count));
        }

        lines.push(String::new()); // trailing newline
        lines.join("\n")
    }

    /// Get metrics as key-value pairs for SHOW METRICS.
    pub fn as_map(&self) -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        let uptime = self.start_time.elapsed().as_secs();
        m.insert("uptime_seconds".to_string(), uptime.to_string());
        m.insert("queries_total".to_string(), self.queries_total.load(Ordering::Relaxed).to_string());
        m.insert("slow_queries_total".to_string(), self.slow_queries_total.load(Ordering::Relaxed).to_string());
        m.insert("connections_total".to_string(), self.connections_total.load(Ordering::Relaxed).to_string());
        m.insert("auth_failures_total".to_string(), self.auth_failures.load(Ordering::Relaxed).to_string());
        m.insert("transactions_committed".to_string(), self.transactions_committed.load(Ordering::Relaxed).to_string());
        m.insert("transactions_rolled_back".to_string(), self.transactions_rolled_back.load(Ordering::Relaxed).to_string());
        m.insert("rows_inserted".to_string(), self.rows_inserted.load(Ordering::Relaxed).to_string());
        m.insert("rows_updated".to_string(), self.rows_updated.load(Ordering::Relaxed).to_string());
        m.insert("rows_deleted".to_string(), self.rows_deleted.load(Ordering::Relaxed).to_string());
        m.insert("rows_read".to_string(), self.rows_read.load(Ordering::Relaxed).to_string());
        m.insert("active_connections".to_string(), self.active_connections.load(Ordering::Relaxed).to_string());
        m.insert("active_transactions".to_string(), self.active_transactions.load(Ordering::Relaxed).to_string());
        m.insert("checkpoint_count".to_string(), self.checkpoint_count.load(Ordering::Relaxed).to_string());
        m.insert("lock_waits_total".to_string(), self.lock_waits.load(Ordering::Relaxed).to_string());
        m.insert("deadlocks_total".to_string(), self.deadlocks_detected.load(Ordering::Relaxed).to_string());
        m
    }
}

impl Default for MetricsRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_export_prometheus_format() {
        let metrics = MetricsRegistry::new();
        metrics.queries_total.store(42, Ordering::Relaxed);
        metrics.slow_queries_total.store(3, Ordering::Relaxed);
        metrics.active_connections.store(5, Ordering::Relaxed);
        let output = metrics.export_prometheus();
        assert!(output.contains("fydb_queries_total 42"));
        assert!(output.contains("fydb_slow_queries_total 3"));
        assert!(output.contains("fydb_active_connections 5"));
        assert!(output.contains("# TYPE fydb_queries_total counter"));
        assert!(output.contains("# TYPE fydb_active_connections gauge"));
    }

    #[test]
    fn metrics_as_map() {
        let metrics = MetricsRegistry::new();
        metrics.queries_total.store(10, Ordering::Relaxed);
        let map = metrics.as_map();
        assert_eq!(map.get("queries_total"), Some(&"10".to_string()));
    }

    #[test]
    fn latency_histogram_observe() {
        let mut hist = LatencyHistogram::new();
        hist.observe(50.0);   // 50us - fits in 100us bucket
        hist.observe(2000.0); // 2ms - fits in 5000us bucket
        assert_eq!(hist.count, 2);
        assert!((hist.sum - 2050.0).abs() < 1e-10);
        // First bucket (100us): should have 1
        assert_eq!(hist.buckets[0].1, 1);
        // 5000us bucket: should have 2 (cumulative)
        assert_eq!(hist.buckets[3].1, 2);
    }
}
