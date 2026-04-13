use std::{
    cmp::Ordering as CmpOrdering,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow};
use fydb_protocol::{ColumnDefinition, OkPacket, StatusFlags, TextResultset, column_type};
use fydb_session::{ConnectionPhase, IsolationLevel, SessionState};
use fydb_sql::{
    AlterTableAction, Assignment, Expr, BinaryOperator, BoolOperator,
    IsolationLevelSpec, MinimalStatement, ObjectName, OrderBy,
    Predicate, PredicateOperator as SqlPredicateOperator, SelectAggregate, SelectAggregateItem,
    SelectJoin, SelectJoinType, SelectProjection, SetScope, parse_minimal,
};
use fydb_storage::{
    AccessPath, Catalog, CatalogError, ColumnCatalog, EventCatalog, IndexCatalog, Privilege,
    ProcedureCatalog, TableCatalog, TriggerCatalog,
    PredicateOperator as StoragePredicateOperator, Row, RowPredicate, RowUpdate,
    normalize_mysql_native_password_verifier,
};
use parking_lot::{Condvar, Mutex, RwLock};
use tokio::sync::watch;
use tracing::warn;

use crate::{
    auth::AuthService,
    binlog::Binlog,
    catalog_store::{
        load_catalog_checkpoint, new_catalog_checkpoint_with_log_epoch, save_catalog_checkpoint,
    },
    data_store::DataStore,
    metrics::MetricsRegistry,
    protocol_error::ProtocolError,
    redo_log::{
        Mutation, RedoRecord, append_redo_record, apply_mutation_with_transaction_id,
        load_redo_records_with_metadata, replay_records, rewrite_redo_log, truncate_redo_log,
    },
    security::{AuditLog, PasswordPolicy},
    undo_log::{UndoMutation, UndoRecord, append_undo_record, load_undo_records, truncate_undo_log},
};

const SQLSTATE_NOT_SUPPORTED: &str = "0A000";
const SQLSTATE_GENERAL_ERROR: &str = "HY000";
const SQLSTATE_UNKNOWN_DATABASE: &str = "42000";
const SQLSTATE_NO_DATABASE: &str = "3D000";
const SQLSTATE_TABLE_EXISTS: &str = "42S01";
const SQLSTATE_TABLE_NOT_FOUND: &str = "42S02";
const SQLSTATE_GROUP_BY_ERROR: &str = "42000";
const SQLSTATE_COLUMN_COUNT_MISMATCH: &str = "21S01";
const SQLSTATE_UNKNOWN_COLUMN: &str = "42S22";
const SQLSTATE_INTEGRITY_CONSTRAINT_VIOLATION: &str = "23000";
const SQLSTATE_NUMERIC_VALUE_OUT_OF_RANGE: &str = "22003";
const SQLSTATE_TRANSACTION_STATE: &str = "25000";
const SQLSTATE_SERIALIZATION_FAILURE: &str = "40001";
const SQLSTATE_INSUFFICIENT_PRIVILEGE: &str = "42000";
const SQLSTATE_SAVEPOINT_ERROR: &str = "3B001";
const SQLSTATE_LOCK_WAIT_TIMEOUT: &str = "HY000";
const SQLSTATE_ACTIVE_SQL_TRANSACTION: &str = "25001";
const INFORMATION_SCHEMA_NAME: &str = "information_schema";
const PERFORMANCE_SCHEMA_NAME: &str = "performance_schema";
const INFORMATION_SCHEMA_TABLES_VIEW: &str = "tables";
const INFORMATION_SCHEMA_SCHEMATA_VIEW: &str = "schemata";
const INFORMATION_SCHEMA_COLUMNS_VIEW: &str = "columns";
const INFORMATION_SCHEMA_STATISTICS_VIEW: &str = "statistics";
const INFORMATION_SCHEMA_TRIGGERS_VIEW: &str = "triggers";
const INFORMATION_SCHEMA_FILES_VIEW: &str = "files";
const INFORMATION_SCHEMA_PARTITIONS_VIEW: &str = "partitions";
const INFORMATION_SCHEMA_ROUTINES_VIEW: &str = "routines";
const INFORMATION_SCHEMA_PARAMETERS_VIEW: &str = "parameters";
const INFORMATION_SCHEMA_EVENTS_VIEW: &str = "events";
const INFORMATION_SCHEMA_VIEWS_VIEW: &str = "views";
const INFORMATION_SCHEMA_KEY_COLUMN_USAGE_VIEW: &str = "key_column_usage";
const INFORMATION_SCHEMA_TABLE_CONSTRAINTS_VIEW: &str = "table_constraints";
const INFORMATION_SCHEMA_REFERENTIAL_CONSTRAINTS_VIEW: &str = "referential_constraints";
const INFORMATION_SCHEMA_CHARACTER_SETS_VIEW: &str = "character_sets";
const INFORMATION_SCHEMA_COLLATIONS_VIEW: &str = "collations";
const INFORMATION_SCHEMA_COLLATION_CHARACTER_SET_APPLICABILITY_VIEW: &str = "collation_character_set_applicability";
const INFORMATION_SCHEMA_ENGINES_VIEW: &str = "engines";
const INFORMATION_SCHEMA_PROCESSLIST_VIEW_NAME: &str = "processlist";
const MYSQL_SCHEMA_NAME: &str = "mysql";
const MYSQL_USER_VIEW: &str = "user";
const PERFORMANCE_SCHEMA_GLOBAL_STATUS_VIEW: &str = "global_status";
const PERFORMANCE_SCHEMA_GLOBAL_VARIABLES_VIEW: &str = "global_variables";
const PERFORMANCE_SCHEMA_PROCESSLIST_VIEW: &str = "processlist";
const PERFORMANCE_SCHEMA_HEALTH_VIEW: &str = "health";
const PERFORMANCE_SCHEMA_LOCKS_VIEW: &str = "locks";
const PERFORMANCE_SCHEMA_TRANSACTIONS_VIEW: &str = "transactions";


// Sub-modules containing helper functions for SQL execution
mod explain;
mod schema_views;
mod undo;
mod runtime_views;
mod query;
mod helpers;
mod system_vars;

// Bring all submodule helpers into scope for use in execute_query
use self::explain::*;
use self::schema_views::*;
use self::undo::*;
use self::runtime_views::*;
// Re-export pub items used by main.rs
pub use self::runtime_views::redact_sql_literals;
use self::query::*;
use self::helpers::*;
use self::system_vars::*;
mod exprs;
mod cmd_txn;
mod cmd_show;
mod cmd_ddl;
mod cmd_dml;
mod cmd_dcl;
mod cmd_session;
mod cmd_stored;
use self::exprs::*;

#[derive(Clone)]
pub struct ServerState {
    pub catalog: Arc<RwLock<Catalog>>,
    pub auth: AuthService,
    snapshot_path: Arc<PathBuf>,
    redo_log_path: Arc<PathBuf>,
    undo_log_path: Arc<PathBuf>,
    backup_root_path: Arc<PathBuf>,
    data_store: Arc<DataStore>,
    pub binlog: Arc<Binlog>,
    pub audit_log: Arc<AuditLog>,
    pub metrics: Arc<MetricsRegistry>,
    pub password_policy: Arc<PasswordPolicy>,
    transaction_contexts: Arc<RwLock<HashMap<u64, TransactionContext>>>,
    write_locks: Arc<Mutex<HashMap<String, ResourceLock>>>,
    gap_locks: Arc<Mutex<Vec<GapLock>>>,
    wait_for_graph: Arc<Mutex<HashMap<u64, BTreeSet<u64>>>>,
    write_lock_condvar: Arc<Condvar>,
    catalog_commit_lock: Arc<Mutex<()>>,
    checkpoint_after_transactions: u64,
    lock_wait_timeout: Duration,
    slow_query_threshold: Duration,
    max_connections: Arc<AtomicU64>,
    uncheckpointed_commits: Arc<AtomicU64>,
    last_checkpoint_transaction_id: Arc<AtomicU64>,
    last_committed_transaction_id: Arc<AtomicU64>,
    log_epoch: Arc<AtomicU64>,
    catalog_version: Arc<AtomicU64>,
    next_transaction_id: Arc<AtomicU64>,
    total_queries: Arc<AtomicU64>,
    slow_queries: Arc<AtomicU64>,
    redo_record_count: Arc<AtomicU64>,
    undo_record_count: Arc<AtomicU64>,
    next_lsn: Arc<AtomicU64>,
    start_time: Arc<Instant>,
    live_sessions: Arc<RwLock<HashMap<u64, LiveSession>>>,
    session_shutdowns: Arc<RwLock<HashMap<u64, watch::Sender<bool>>>>,
    pending_connections: Arc<AtomicU64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionOutcome {
    Ok(OkPacket),
    Resultset(TextResultset),
}

#[derive(Debug, Clone)]
struct TransactionContext {
    transaction_id: u64,
    snapshot_transaction_id: u64,
    isolation_level: IsolationLevel,
    pending_mutations: Vec<Mutation>,
    lock_keys: Vec<String>,
    savepoints: Vec<Savepoint>,
    gap_lock_keys: Vec<String>,
}

#[derive(Debug, Clone)]
struct Savepoint {
    name: String,
    pending_mutation_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockMode {
    Shared,
    Exclusive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LockRequest {
    key: String,
    mode: LockMode,
}

#[derive(Debug, Clone, Default)]
struct ResourceLock {
    shared_owners: BTreeSet<u64>,
    exclusive_owner: Option<u64>,
}

/// A gap lock prevents phantom inserts in a scanned range during REPEATABLE READ.
#[derive(Debug, Clone)]
struct GapLock {
    schema: String,
    table: String,
    column: String,
    lower_bound: Option<String>,
    upper_bound: Option<String>,
    session_id: u64,
}

#[derive(Debug, Clone)]
struct SystemView {
    name: String,
    columns: Vec<ColumnCatalog>,
    rows: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LiveSession {
    session_id: u64,
    connection_id: u32,
    user: Option<String>,
    schema: Option<String>,
    phase: ConnectionPhase,
    command: String,
    in_transaction: bool,
    isolation_level: IsolationLevel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VisibleTransaction {
    session_id: u64,
    transaction_id: u64,
    snapshot_transaction_id: u64,
    isolation_level: IsolationLevel,
    pending_mutations: usize,
    lock_keys: usize,
    savepoints: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VisibleLock {
    resource_key: String,
    lock_mode: String,
    owners: String,
}

impl ServerState {
    pub fn bootstrap(
        snapshot_path: PathBuf,
        redo_log_path: PathBuf,
        undo_log_path: PathBuf,
        backup_root_path: PathBuf,
        data_dir: PathBuf,
        checkpoint_after_transactions: u64,
        lock_wait_timeout_ms: u64,
        slow_query_threshold_ms: u64,
        max_connections: u64,
        bootstrap_root_password_verifier: Option<String>,
    ) -> anyhow::Result<Self> {
        let mut checkpoint = load_catalog_checkpoint(&snapshot_path).with_context(|| {
            format!(
                "failed to initialize catalog from snapshot {}",
                snapshot_path.display()
            )
        })?;
        let mut checkpoint_changed = checkpoint.catalog.ensure_builtin_databases();
        checkpoint_changed |= checkpoint.catalog.upgrade_password_verifiers();
        let (redo_records, redo_records_changed) = load_redo_records_with_metadata(&redo_log_path).with_context(|| {
            format!("failed to initialize redo log from {}", redo_log_path.display())
        })?;
        if redo_records_changed {
            rewrite_redo_log(&redo_log_path, &redo_records).with_context(|| {
                format!("failed to rewrite normalized redo log {}", redo_log_path.display())
            })?;
        }
        let unapplied_records: Vec<_> = redo_records
            .into_iter()
            .filter(|record| {
                record.log_epoch == checkpoint.log_epoch
                    && record.transaction_id > checkpoint.last_applied_transaction_id
            })
            .collect();
        if !unapplied_records.is_empty() {
            replay_records(&mut checkpoint.catalog, &unapplied_records)
                .context("failed to replay redo log during bootstrap")?;
            if let Some(last_record) = unapplied_records.last() {
                checkpoint.last_applied_transaction_id = last_record.transaction_id;
            }
            checkpoint_changed = true;
        }

        checkpoint_changed |= checkpoint.catalog.repair_row_metadata();
        if checkpoint.catalog.superuser_count() == 0 {
            let Some(password_verifier) = bootstrap_root_password_verifier else {
                return Err(anyhow!(
                    "no superuser account found; set FYDB_BOOTSTRAP_ROOT_PASSWORD before first startup"
                ));
            };
            checkpoint
                .catalog
                .create_user_with_verifier("root", &password_verifier, true)
                .context("failed to create bootstrap superuser")?;
            checkpoint_changed = true;
        }

        if checkpoint_changed {
            save_catalog_checkpoint(
                &snapshot_path,
                &new_catalog_checkpoint_with_log_epoch(
                    checkpoint.last_applied_transaction_id,
                    checkpoint.log_epoch,
                    checkpoint.catalog.clone(),
                ),
            )
            .with_context(|| {
                format!(
                    "failed to checkpoint recovered catalog to {}",
                    snapshot_path.display()
                )
            })?;
        }

        if !unapplied_records.is_empty() {
            truncate_redo_log(&redo_log_path).with_context(|| {
                format!("failed to truncate redo log {}", redo_log_path.display())
            })?;
        }

        if !load_undo_records(&undo_log_path)
            .with_context(|| format!("failed to initialize undo log from {}", undo_log_path.display()))?
            .is_empty()
        {
            truncate_undo_log(&undo_log_path).with_context(|| {
                format!("failed to truncate undo log {}", undo_log_path.display())
            })?;
        }

        let last_checkpoint_transaction_id = checkpoint.last_applied_transaction_id;

        // Initialize per-table data store and attach heap paths for lazy row loading.
        let data_store = DataStore::new(data_dir)
            .context("failed to initialize per-table data store")?;
        checkpoint.catalog.attach_data_dir(data_store.data_dir(), true);

        // Initialize binlog.
        let binlog_path = snapshot_path.with_extension("binlog");
        let server_uuid = format!("fydb-{:x}", std::process::id());
        let binlog = Binlog::open(binlog_path, server_uuid)
            .context("failed to initialize binlog")?;

        Ok(Self {
            catalog: Arc::new(RwLock::new(checkpoint.catalog)),
            auth: AuthService,
            snapshot_path: Arc::new(snapshot_path),
            redo_log_path: Arc::new(redo_log_path),
            undo_log_path: Arc::new(undo_log_path),
            backup_root_path: Arc::new(backup_root_path),
            data_store: Arc::new(data_store),
            binlog: Arc::new(binlog),
            audit_log: Arc::new(AuditLog::new(10_000, true)),
            metrics: Arc::new(MetricsRegistry::new()),
            password_policy: Arc::new(PasswordPolicy::default()),
            transaction_contexts: Arc::new(RwLock::new(HashMap::new())),
            write_locks: Arc::new(Mutex::new(HashMap::new())),
            gap_locks: Arc::new(Mutex::new(Vec::new())),
            wait_for_graph: Arc::new(Mutex::new(HashMap::new())),
            write_lock_condvar: Arc::new(Condvar::new()),
            catalog_commit_lock: Arc::new(Mutex::new(())),
            checkpoint_after_transactions: checkpoint_after_transactions.max(1),
            lock_wait_timeout: Duration::from_millis(lock_wait_timeout_ms.max(1)),
            slow_query_threshold: Duration::from_millis(slow_query_threshold_ms),
            max_connections: Arc::new(AtomicU64::new(max_connections.max(1))),
            uncheckpointed_commits: Arc::new(AtomicU64::new(0)),
            last_checkpoint_transaction_id: Arc::new(AtomicU64::new(
                last_checkpoint_transaction_id,
            )),
            last_committed_transaction_id: Arc::new(AtomicU64::new(
                last_checkpoint_transaction_id,
            )),
            log_epoch: Arc::new(AtomicU64::new(checkpoint.log_epoch)),
            catalog_version: Arc::new(AtomicU64::new(0)),
            next_transaction_id: Arc::new(AtomicU64::new(
                checkpoint.last_applied_transaction_id + 1,
            )),
            total_queries: Arc::new(AtomicU64::new(0)),
            slow_queries: Arc::new(AtomicU64::new(0)),
            redo_record_count: Arc::new(AtomicU64::new(0)),
            undo_record_count: Arc::new(AtomicU64::new(0)),
            next_lsn: Arc::new(AtomicU64::new(1)),
            start_time: Arc::new(Instant::now()),
            live_sessions: Arc::new(RwLock::new(HashMap::new())),
            session_shutdowns: Arc::new(RwLock::new(HashMap::new())),
            pending_connections: Arc::new(AtomicU64::new(0)),
        })
    }

    pub fn persist_catalog_snapshot(
        &self,
        last_applied_transaction_id: u64,
        snapshot: &Catalog,
    ) -> Result<(), ProtocolError> {
        save_catalog_checkpoint(
            &self.snapshot_path,
            &new_catalog_checkpoint_with_log_epoch(
                last_applied_transaction_id,
                self.log_epoch.load(Ordering::SeqCst),
                snapshot.clone(),
            ),
        )
        .map_err(|error| {
            ProtocolError::new(
                1105,
                SQLSTATE_GENERAL_ERROR,
                format!("failed to persist catalog snapshot: {error}"),
            )
        })
    }

    pub fn begin_transaction_with_isolation(
        &self,
        session_id: u64,
        isolation_level: IsolationLevel,
    ) -> Result<(), ProtocolError> {
        if self.transaction_contexts.read().contains_key(&session_id) {
            return Err(ProtocolError::new(
                1192,
                SQLSTATE_TRANSACTION_STATE,
                "transaction already active",
            ));
        }

        let snapshot_transaction_id = {
            let _commit_guard = self.catalog_commit_lock.lock();
            self.last_committed_transaction_id.load(Ordering::SeqCst)
        };

        let mut contexts = self.transaction_contexts.write();
        if contexts.contains_key(&session_id) {
            return Err(ProtocolError::new(
                1192,
                SQLSTATE_TRANSACTION_STATE,
                "transaction already active",
            ));
        }

        contexts.insert(
            session_id,
            TransactionContext {
                transaction_id: self.next_transaction_id.fetch_add(1, Ordering::SeqCst),
                snapshot_transaction_id,
                isolation_level,
                pending_mutations: Vec::new(),
                lock_keys: Vec::new(),
                savepoints: Vec::new(),
                gap_lock_keys: Vec::new(),
            },
        );
        Ok(())
    }

    pub fn commit_transaction(&self, session_id: u64) -> Result<(), ProtocolError> {
        let transaction = {
            let contexts = self.transaction_contexts.read();
            contexts
                .get(&session_id)
                .cloned()
                .ok_or_else(|| {
                    ProtocolError::new(
                        1192,
                        SQLSTATE_TRANSACTION_STATE,
                        "no active transaction",
                    )
                })?
        };

        if transaction.pending_mutations.is_empty() {
            self.transaction_contexts.write().remove(&session_id);
            self.release_write_locks(session_id, &transaction.lock_keys);
            return Ok(());
        }

        let _commit_guard = self.catalog_commit_lock.lock();
        let base_catalog = self.catalog.read().clone();
        let mut merged_catalog = base_catalog.clone();
        for mutation in &transaction.pending_mutations {
            apply_mutation_with_transaction_id(
                &mut merged_catalog,
                mutation,
                transaction.transaction_id,
            )
            .map_err(|error| {
                ProtocolError::new(
                    1105,
                    SQLSTATE_GENERAL_ERROR,
                    format!("failed to apply transaction during commit: {error}"),
                )
            })?;
        }

        self.append_committed_batch(transaction.transaction_id, &transaction.pending_mutations)?;
        if let Err(error) = self.append_undo_batch(
            transaction.transaction_id,
            &base_catalog,
            &transaction.pending_mutations,
        ) {
            warn!(
                transaction_id = transaction.transaction_id,
                ?error,
                "undo log append failed after durable redo; transaction remains committed"
            );
        }
        // Append binlog event for committed transaction.
        {
            let summary = summarize_mutations(&transaction.pending_mutations);
            if let Err(error) = self.binlog.append(transaction.transaction_id, &summary) {
                warn!(transaction_id = transaction.transaction_id, ?error, "binlog append failed");
            }
        }
        *self.catalog.write() = merged_catalog.clone();
        self.last_committed_transaction_id
            .store(transaction.transaction_id, Ordering::SeqCst);
        self.catalog_version.fetch_add(1, Ordering::SeqCst);
        // Increment metrics counters.
        self.metrics.transactions_committed.fetch_add(1, Ordering::Relaxed);
        self.note_committed_batch(transaction.transaction_id, &merged_catalog);
        self.transaction_contexts.write().remove(&session_id);
        self.release_write_locks(session_id, &transaction.lock_keys);
        self.release_gap_locks(session_id);
        Ok(())
    }

    pub fn rollback_transaction(&self, session_id: u64) -> Result<(), ProtocolError> {
        let removed = self.transaction_contexts.write().remove(&session_id);
        let Some(context) = removed else {
            return Err(ProtocolError::new(
                1192,
                SQLSTATE_TRANSACTION_STATE,
                "no active transaction",
            ));
        };
        self.release_write_locks(session_id, &context.lock_keys);
        self.release_gap_locks(session_id);
        Ok(())
    }

    pub fn abort_session(&self, session_id: u64) {
        if let Some(context) = self.transaction_contexts.write().remove(&session_id) {
            self.release_write_locks(session_id, &context.lock_keys);
        }
        self.release_gap_locks(session_id);
    }

    pub fn update_live_session(&self, session: &SessionState, command: impl Into<String>) {
        self.live_sessions.write().insert(
            session.session_id,
            LiveSession {
                session_id: session.session_id,
                connection_id: session.connection_id,
                user: session.authenticated_user.clone(),
                schema: session.current_schema.clone(),
                phase: session.phase,
                command: command.into(),
                in_transaction: session.in_transaction,
                isolation_level: session.isolation_level,
            },
        );
    }

    pub fn register_live_session(
        &self,
        session: &SessionState,
        command: impl Into<String>,
    ) -> watch::Receiver<bool> {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        self.session_shutdowns
            .write()
            .insert(session.session_id, shutdown_tx);
        self.update_live_session(session, command);
        shutdown_rx
    }

    pub fn remove_live_session(&self, session_id: u64) {
        self.live_sessions.write().remove(&session_id);
        self.session_shutdowns.write().remove(&session_id);
    }

    pub fn live_session_count(&self) -> usize {
        self.live_sessions.read().len()
    }

    pub fn total_connection_count(&self) -> u64 {
        self.live_sessions.read().len() as u64 + self.pending_connections.load(Ordering::Relaxed)
    }

    pub fn increment_pending_connections(&self) {
        self.pending_connections.fetch_add(1, Ordering::Relaxed);
    }

    pub fn decrement_pending_connections(&self) {
        self.pending_connections.fetch_sub(1, Ordering::Relaxed);
    }

    pub fn record_query(&self, elapsed: Duration, sql: &str) {
        self.total_queries.fetch_add(1, Ordering::Relaxed);
        self.metrics.queries_total.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut hist) = self.metrics.query_latency_us.lock() { hist.observe(elapsed.as_micros() as f64); }
        if !self.slow_query_threshold.is_zero() && elapsed >= self.slow_query_threshold {
            self.slow_queries.fetch_add(1, Ordering::Relaxed);
            self.metrics.slow_queries_total.fetch_add(1, Ordering::Relaxed);
            let redacted = redact_sql_literals(sql);
            const MAX_LOG_SQL_LEN: usize = 512;
            let truncated: &str = if redacted.len() <= MAX_LOG_SQL_LEN {
                &redacted
            } else {
                let end = redacted.floor_char_boundary(MAX_LOG_SQL_LEN);
                &redacted[..end]
            };
            let suffix = if redacted.len() > MAX_LOG_SQL_LEN {
                format!("... ({} bytes total)", sql.len())
            } else {
                String::new()
            };
            warn!(
                elapsed_ms = elapsed.as_millis(),
                sql = %format_args!("{truncated}{suffix}"),
                "slow query detected"
            );
        }
    }

    pub fn uptime_seconds(&self) -> u64 {
        self.start_time.elapsed().as_secs()
    }

    pub fn total_queries(&self) -> u64 {
        self.total_queries.load(Ordering::Relaxed)
    }

    pub fn slow_query_count(&self) -> u64 {
        self.slow_queries.load(Ordering::Relaxed)
    }

    pub fn max_connections(&self) -> u64 {
        self.max_connections.load(Ordering::Relaxed)
    }

    pub fn set_max_connections(&self, value: u64) {
        self.max_connections.store(value.max(1), Ordering::Relaxed);
    }

    fn list_visible_sessions(&self, session: &SessionState) -> Result<Vec<LiveSession>, ProtocolError> {
        let current_user = require_authenticated_user(session)?;
        let is_superuser = self
            .read_catalog(session, |catalog| {
                catalog
                    .get_user(&current_user)
                    .map(|user| user.superuser)
                    .map_err(map_catalog_error)
            })?;

        let sessions = self
            .live_sessions
            .read()
            .values()
            .filter(|live_session| {
                is_superuser
                    || live_session
                        .user
                        .as_deref()
                        .is_some_and(|user| user.eq_ignore_ascii_case(&current_user))
            })
            .cloned()
            .collect();
        Ok(sessions)
    }

    fn list_visible_transactions(
        &self,
        session: &SessionState,
    ) -> Result<Vec<VisibleTransaction>, ProtocolError> {
        let current_user = require_authenticated_user(session)?;
        let is_superuser = self.read_catalog(session, |catalog| {
            catalog
                .get_user(&current_user)
                .map(|user| user.superuser)
                .map_err(map_catalog_error)
        })?;
        let sessions = self.live_sessions.read().clone();
        let transactions = self.transaction_contexts.read();
        let mut rows = Vec::new();
        for (session_id, context) in transactions.iter() {
            let visible = is_superuser
                || sessions
                    .get(session_id)
                    .and_then(|live_session| live_session.user.as_deref())
                    .is_some_and(|user| user.eq_ignore_ascii_case(&current_user));
            if !visible {
                continue;
            }
            rows.push(VisibleTransaction {
                session_id: *session_id,
                transaction_id: context.transaction_id,
                snapshot_transaction_id: context.snapshot_transaction_id,
                isolation_level: context.isolation_level,
                pending_mutations: context.pending_mutations.len(),
                lock_keys: context.lock_keys.len(),
                savepoints: context.savepoints.len(),
            });
        }
        rows.sort_by_key(|row| row.transaction_id);
        Ok(rows)
    }

    fn list_visible_locks(&self, session: &SessionState) -> Result<Vec<VisibleLock>, ProtocolError> {
        let current_user = require_authenticated_user(session)?;
        let is_superuser = self.read_catalog(session, |catalog| {
            catalog
                .get_user(&current_user)
                .map(|user| user.superuser)
                .map_err(map_catalog_error)
        })?;
        let sessions = self.live_sessions.read().clone();
        let locks = self.write_locks.lock();
        let mut rows = Vec::new();
        for (resource_key, lock) in locks.iter() {
            let shared_owner_names = lock
                .shared_owners
                .iter()
                .map(|owner| format_lock_owner(*owner, &sessions))
                .collect::<Vec<_>>();
            if !shared_owner_names.is_empty()
                && (is_superuser
                    || shared_owner_names
                        .iter()
                        .any(|owner| owner_has_user(owner, &current_user)))
            {
                rows.push(VisibleLock {
                    resource_key: resource_key.clone(),
                    lock_mode: "SHARED".to_string(),
                    owners: shared_owner_names.join(","),
                });
            }

            if let Some(owner) = lock.exclusive_owner {
                let owner_name = format_lock_owner(owner, &sessions);
                if is_superuser || owner_has_user(&owner_name, &current_user) {
                    rows.push(VisibleLock {
                        resource_key: resource_key.clone(),
                        lock_mode: "EXCLUSIVE".to_string(),
                        owners: owner_name,
                    });
                }
            }
        }
        rows.sort_by(|left, right| {
            left.resource_key
                .cmp(&right.resource_key)
                .then(left.lock_mode.cmp(&right.lock_mode))
        });
        Ok(rows)
    }

    pub fn kill_connection(
        &self,
        session: &SessionState,
        connection_id: u64,
    ) -> Result<u64, ProtocolError> {
        let current_user = require_authenticated_user(session)?;
        let is_superuser = self.read_catalog(session, |catalog| {
            catalog
                .get_user(&current_user)
                .map(|user| user.superuser)
                .map_err(map_catalog_error)
        })?;
        let target = self
            .live_sessions
            .read()
            .values()
            .find(|live_session| u64::from(live_session.connection_id) == connection_id)
            .cloned()
            .ok_or_else(|| {
                ProtocolError::new(
                    1094,
                    SQLSTATE_GENERAL_ERROR,
                    format!("Unknown thread id: {connection_id}"),
                )
            })?;
        let owns_session = target
            .user
            .as_deref()
            .is_some_and(|user| user.eq_ignore_ascii_case(&current_user));
        if !is_superuser && !owns_session {
            return Err(ProtocolError::new(
                1095,
                SQLSTATE_INSUFFICIENT_PRIVILEGE,
                "You are not owner of thread",
            ));
        }

        self.abort_session(target.session_id);
        if let Some(shutdown) = self
            .session_shutdowns
            .read()
            .get(&target.session_id)
            .cloned()
        {
            let _ = shutdown.send(true);
        }
        self.remove_live_session(target.session_id);
        Ok(connection_id)
    }

    pub fn create_savepoint(&self, session_id: u64, name: &str) -> Result<(), ProtocolError> {
        let mut contexts = self.transaction_contexts.write();
        let context = contexts.get_mut(&session_id).ok_or_else(|| {
            ProtocolError::new(1192, SQLSTATE_TRANSACTION_STATE, "no active transaction")
        })?;
        context
            .savepoints
            .retain(|savepoint| !savepoint.name.eq_ignore_ascii_case(name));
        context.savepoints.push(Savepoint {
            name: name.to_string(),
            pending_mutation_count: context.pending_mutations.len(),
        });
        Ok(())
    }

    pub fn rollback_to_savepoint(
        &self,
        session_id: u64,
        name: &str,
    ) -> Result<(), ProtocolError> {
        let mut contexts = self.transaction_contexts.write();
        let context = contexts.get_mut(&session_id).ok_or_else(|| {
            ProtocolError::new(1192, SQLSTATE_TRANSACTION_STATE, "no active transaction")
        })?;
        let Some(index) = context
            .savepoints
            .iter()
            .rposition(|savepoint| savepoint.name.eq_ignore_ascii_case(name))
        else {
            return Err(savepoint_not_found_error(name));
        };

        let savepoint = context.savepoints[index].clone();
        context
            .pending_mutations
            .truncate(savepoint.pending_mutation_count);
        context.savepoints.truncate(index + 1);
        Ok(())
    }

    pub fn release_savepoint(&self, session_id: u64, name: &str) -> Result<(), ProtocolError> {
        let mut contexts = self.transaction_contexts.write();
        let context = contexts.get_mut(&session_id).ok_or_else(|| {
            ProtocolError::new(1192, SQLSTATE_TRANSACTION_STATE, "no active transaction")
        })?;
        let Some(index) = context
            .savepoints
            .iter()
            .rposition(|savepoint| savepoint.name.eq_ignore_ascii_case(name))
        else {
            return Err(savepoint_not_found_error(name));
        };

        context.savepoints.remove(index);
        Ok(())
    }

    pub fn read_catalog<T>(
        &self,
        session: &SessionState,
        reader: impl FnOnce(&Catalog) -> Result<T, ProtocolError>,
    ) -> Result<T, ProtocolError> {
        if session.in_transaction {
            if let Some(context) = self.transaction_contexts.read().get(&session.session_id).cloned() {
                let view = self.build_transaction_catalog_view(&context)?;
                return reader(&view);
            }
        }

        let catalog = self.catalog.read();
        reader(&catalog)
    }

    pub fn apply_catalog_change<T>(
        &self,
        session: &SessionState,
        mutations: Vec<Mutation>,
        writer: impl FnOnce(&mut Catalog, u64) -> Result<T, ProtocolError>,
    ) -> Result<T, ProtocolError> {
        if session.in_transaction {
            let newly_acquired = self.acquire_statement_locks(session, &mutations)?;
            let context = self
                .transaction_contexts
                .read()
                .get(&session.session_id)
                .cloned()
                .ok_or_else(|| {
                ProtocolError::new(
                    1192,
                    SQLSTATE_TRANSACTION_STATE,
                    "no active transaction",
                )
            })?;
            let mut tx_view = self.build_transaction_catalog_view(&context)?;
            let result = match writer(&mut tx_view, context.transaction_id) {
                Ok(result) => result,
                Err(error) => {
                    self.release_write_locks(session.session_id, &newly_acquired);
                    return Err(error);
                }
            };
            let mut contexts = self.transaction_contexts.write();
            let context = contexts.get_mut(&session.session_id).ok_or_else(|| {
                ProtocolError::new(
                    1192,
                    SQLSTATE_TRANSACTION_STATE,
                    "no active transaction",
                )
            })?;
            context.pending_mutations.extend(mutations);
            context.lock_keys.extend(newly_acquired);
            return Ok(result);
        }

        let newly_acquired = self.acquire_statement_locks(session, &mutations)?;
        let _commit_guard = self.catalog_commit_lock.lock();
        let base_catalog = self.catalog.read().clone();
        let mut next_catalog = base_catalog.clone();
        let transaction_id = self.next_transaction_id.fetch_add(1, Ordering::SeqCst);
        let result = match writer(&mut next_catalog, transaction_id) {
            Ok(result) => result,
            Err(error) => {
                self.release_write_locks(session.session_id, &newly_acquired);
                return Err(error);
            }
        };
        if let Err(error) = self.append_committed_batch(transaction_id, &mutations) {
            self.release_write_locks(session.session_id, &newly_acquired);
            return Err(error);
        }
        if let Err(error) = self.append_undo_batch(transaction_id, &base_catalog, &mutations) {
            warn!(
                transaction_id,
                ?error,
                "undo log append failed after durable redo; transaction remains committed"
            );
        }
        *self.catalog.write() = next_catalog;
        self.last_committed_transaction_id
            .store(transaction_id, Ordering::SeqCst);
        self.catalog_version.fetch_add(1, Ordering::SeqCst);
        let snapshot = self.catalog.read().clone();
        self.note_committed_batch(transaction_id, &snapshot);
        self.release_write_locks(session.session_id, &newly_acquired);
        Ok(result)
    }

    pub fn apply_catalog_change_dynamic<T>(
        &self,
        session: &SessionState,
        lock_mutations: Vec<Mutation>,
        writer: impl FnOnce(&mut Catalog, u64) -> Result<(T, Vec<Mutation>), ProtocolError>,
    ) -> Result<T, ProtocolError> {
        if session.in_transaction {
            let newly_acquired = self.acquire_statement_locks(session, &lock_mutations)?;
            let context = self
                .transaction_contexts
                .read()
                .get(&session.session_id)
                .cloned()
                .ok_or_else(|| {
                    ProtocolError::new(
                        1192,
                        SQLSTATE_TRANSACTION_STATE,
                        "no active transaction",
                    )
                })?;
            let mut tx_view = self.build_transaction_catalog_view(&context)?;
            let (result, actual_mutations) = match writer(&mut tx_view, context.transaction_id) {
                Ok(result) => result,
                Err(error) => {
                    self.release_write_locks(session.session_id, &newly_acquired);
                    return Err(error);
                }
            };
            let mut contexts = self.transaction_contexts.write();
            let context = contexts.get_mut(&session.session_id).ok_or_else(|| {
                ProtocolError::new(
                    1192,
                    SQLSTATE_TRANSACTION_STATE,
                    "no active transaction",
                )
            })?;
            context.pending_mutations.extend(actual_mutations);
            context.lock_keys.extend(newly_acquired);
            return Ok(result);
        }

        let newly_acquired = self.acquire_statement_locks(session, &lock_mutations)?;
        let _commit_guard = self.catalog_commit_lock.lock();
        let base_catalog = self.catalog.read().clone();
        let mut next_catalog = base_catalog.clone();
        let transaction_id = self.next_transaction_id.fetch_add(1, Ordering::SeqCst);
        let (result, actual_mutations) = match writer(&mut next_catalog, transaction_id) {
            Ok(result) => result,
            Err(error) => {
                self.release_write_locks(session.session_id, &newly_acquired);
                return Err(error);
            }
        };
        if let Err(error) = self.append_committed_batch(transaction_id, &actual_mutations) {
            self.release_write_locks(session.session_id, &newly_acquired);
            return Err(error);
        }
        if let Err(error) = self.append_undo_batch(transaction_id, &base_catalog, &actual_mutations) {
            warn!(
                transaction_id,
                ?error,
                "undo log append failed after durable redo; transaction remains committed"
            );
        }
        // Append binlog event for auto-committed mutation.
        if !actual_mutations.is_empty() {
            let summary = summarize_mutations(&actual_mutations);
            if let Err(error) = self.binlog.append(transaction_id, &summary) {
                warn!(transaction_id, ?error, "binlog append failed");
            }
            self.metrics.transactions_committed.fetch_add(1, Ordering::Relaxed);
        }
        *self.catalog.write() = next_catalog;
        self.last_committed_transaction_id
            .store(transaction_id, Ordering::SeqCst);
        self.catalog_version.fetch_add(1, Ordering::SeqCst);
        let snapshot = self.catalog.read().clone();
        self.note_committed_batch(transaction_id, &snapshot);
        self.release_write_locks(session.session_id, &newly_acquired);
        Ok(result)
    }

    pub fn checkpoint_catalog(&self) -> Result<u64, ProtocolError> {
        let _commit_guard = self.catalog_commit_lock.lock();
        let transaction_id = self.last_committed_transaction_id.load(Ordering::SeqCst);
        let prune_horizon = self.prune_horizon_transaction_id(transaction_id);
        let mut snapshot = self.catalog.read().materialize_all_rows().map_err(map_catalog_error)?;
        snapshot.prune_row_versions(prune_horizon);
        self.perform_checkpoint_locked(transaction_id, &snapshot)?;
        // Persist all table rows to per-table binary data files.
        if let Err(error) = self.data_store.persist_all_tables(&snapshot) {
            warn!(?error, "failed to persist table data files during checkpoint");
        }
        snapshot.attach_data_dir(self.data_store.data_dir(), true);
        *self.catalog.write() = snapshot;
        Ok(transaction_id)
    }

    fn append_committed_batch(
        &self,
        transaction_id: u64,
        mutations: &[Mutation],
    ) -> Result<(), ProtocolError> {
        if mutations.is_empty() {
            return Ok(());
        }

        let lsn = self.next_lsn.fetch_add(1, Ordering::SeqCst);
        let record = RedoRecord {
            log_epoch: self.log_epoch.load(Ordering::SeqCst),
            transaction_id,
            lsn,
            mutations: mutations.to_vec(),
        };

        append_redo_record(&self.redo_log_path, &record).map_err(|error| {
            ProtocolError::new(
                1105,
                SQLSTATE_GENERAL_ERROR,
                format!("failed to append redo log: {error}"),
            )
        })?;
        self.redo_record_count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn append_undo_batch(
        &self,
        transaction_id: u64,
        base_catalog: &Catalog,
        mutations: &[Mutation],
    ) -> Result<(), ProtocolError> {
        let Some(record) = build_undo_record(transaction_id, base_catalog, mutations)? else {
            return Ok(());
        };

        append_undo_record(&self.undo_log_path, &record).map_err(|error| {
            ProtocolError::new(
                1105,
                SQLSTATE_GENERAL_ERROR,
                format!("failed to append undo log: {error}"),
            )
        })?;
        self.undo_record_count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn note_committed_batch(&self, transaction_id: u64, snapshot: &Catalog) {
        let pending = self
            .uncheckpointed_commits
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1);
        if pending >= self.checkpoint_after_transactions {
            let prune_horizon = self.prune_horizon_transaction_id(transaction_id);
            let mut pruned_snapshot = match snapshot.materialize_all_rows() {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    warn!(transaction_id, ?error, "failed to materialize rows before auto-checkpoint");
                    return;
                }
            };
            pruned_snapshot.prune_row_versions(prune_horizon);
            if let Err(error) = self.perform_checkpoint_locked(transaction_id, &pruned_snapshot) {
                warn!(
                    transaction_id,
                    ?error,
                    "checkpoint failed after durable commit; redo log retained for recovery"
                );
            } else if let Err(error) = self.data_store.persist_all_tables(&pruned_snapshot) {
                warn!(transaction_id, ?error, "failed to persist table data files during auto-checkpoint");
            } else {
                pruned_snapshot.attach_data_dir(self.data_store.data_dir(), true);
                *self.catalog.write() = pruned_snapshot;
            }
        }
    }

    fn perform_checkpoint_locked(
        &self,
        transaction_id: u64,
        snapshot: &Catalog,
    ) -> Result<(), ProtocolError> {
        self.persist_catalog_snapshot(transaction_id, snapshot)?;
        truncate_redo_log(&self.redo_log_path).map_err(|error| {
            ProtocolError::new(
                1105,
                SQLSTATE_GENERAL_ERROR,
                format!("failed to truncate redo log: {error}"),
            )
        })?;
        truncate_undo_log(&self.undo_log_path).map_err(|error| {
            ProtocolError::new(
                1105,
                SQLSTATE_GENERAL_ERROR,
                format!("failed to truncate undo log: {error}"),
            )
        })?;
        self.redo_record_count.store(0, Ordering::Relaxed);
        self.undo_record_count.store(0, Ordering::Relaxed);
        self.last_checkpoint_transaction_id
            .store(transaction_id, Ordering::SeqCst);
        self.uncheckpointed_commits.store(0, Ordering::SeqCst);
        Ok(())
    }

    fn resolve_backup_path(&self, user_path: &str) -> Result<PathBuf, ProtocolError> {
        let relative = sanitize_backup_relative_path(user_path)?;
        Ok(self.backup_root_path.join(relative))
    }
}

fn sanitize_backup_relative_path(user_path: &str) -> Result<PathBuf, ProtocolError> {
    let path = PathBuf::from(user_path);
    if path.is_absolute() {
        return Err(ProtocolError::new(
            1105,
            SQLSTATE_GENERAL_ERROR,
            "BACKUP/RESTORE path must be relative (absolute paths are not allowed)",
        ));
    }
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                return Err(ProtocolError::new(
                    1105,
                    SQLSTATE_GENERAL_ERROR,
                    "BACKUP/RESTORE path must not contain '..' components",
                ));
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                return Err(ProtocolError::new(
                    1105,
                    SQLSTATE_GENERAL_ERROR,
                    "BACKUP/RESTORE path must be a simple relative path",
                ));
            }
            _ => {}
        }
    }
    if path.as_os_str().is_empty() {
        return Err(ProtocolError::new(
            1105,
            SQLSTATE_GENERAL_ERROR,
            "BACKUP/RESTORE path must not be empty",
        ));
    }
    Ok(path)
}

impl ServerState {

    fn backup_to_path(&self, path: PathBuf) -> Result<u64, ProtocolError> {
        let _commit_guard = self.catalog_commit_lock.lock();
        let transaction_id = self.last_committed_transaction_id.load(Ordering::SeqCst);
        let snapshot = self.catalog.read().materialize_all_rows().map_err(map_catalog_error)?;
        save_catalog_checkpoint(
            &path,
            &new_catalog_checkpoint_with_log_epoch(
                transaction_id,
                self.log_epoch.load(Ordering::SeqCst),
                snapshot,
            ),
        )
        .map_err(|error| {
            ProtocolError::new(
                1105,
                SQLSTATE_GENERAL_ERROR,
                format!("failed to write backup {}: {error}", path.display()),
            )
        })?;
        Ok(transaction_id)
    }

    fn restore_from_path(&self, current_session_id: u64, path: PathBuf) -> Result<u64, ProtocolError> {
        if !self.transaction_contexts.read().is_empty() {
            return Err(ProtocolError::new(
                1568,
                SQLSTATE_ACTIVE_SQL_TRANSACTION,
                "cannot run RESTORE while transactions are active",
            ));
        }
        if self
            .live_sessions
            .read()
            .values()
            .any(|live_session| live_session.session_id != current_session_id)
        {
            return Err(ProtocolError::new(
                1105,
                SQLSTATE_GENERAL_ERROR,
                "cannot run RESTORE while live sessions are connected; disconnect other clients first",
            ));
        }

        let _commit_guard = self.catalog_commit_lock.lock();
        let mut checkpoint = load_catalog_checkpoint(&path).map_err(|error| {
            ProtocolError::new(
                1105,
                SQLSTATE_GENERAL_ERROR,
                format!("failed to load restore source {}: {error}", path.display()),
            )
        })?;
        checkpoint.catalog.ensure_builtin_databases();
        checkpoint.catalog.repair_row_metadata();
        let new_log_epoch = self
            .log_epoch
            .load(Ordering::SeqCst)
            .max(checkpoint.log_epoch)
            .saturating_add(1)
            .max(1);

        save_catalog_checkpoint(
            &self.snapshot_path,
            &new_catalog_checkpoint_with_log_epoch(
                checkpoint.last_applied_transaction_id,
                new_log_epoch,
                checkpoint.catalog.clone(),
            ),
        )
        .map_err(|error| {
            ProtocolError::new(
                1105,
                SQLSTATE_GENERAL_ERROR,
                format!(
                    "failed to persist restored snapshot {}: {error}",
                    self.snapshot_path.display()
                ),
            )
        })?;
        if let Err(error) = truncate_redo_log(&self.redo_log_path) {
            warn!(
                ?error,
                path = %self.redo_log_path.display(),
                "restore persisted a new log epoch but failed to truncate the previous redo log"
            );
        }
        if let Err(error) = truncate_undo_log(&self.undo_log_path) {
            warn!(
                ?error,
                path = %self.undo_log_path.display(),
                "restore persisted a new snapshot but failed to truncate the previous undo log"
            );
        }
        self.redo_record_count.store(0, Ordering::Relaxed);
        self.undo_record_count.store(0, Ordering::Relaxed);

        *self.catalog.write() = checkpoint.catalog;
        self.last_committed_transaction_id
            .store(checkpoint.last_applied_transaction_id, Ordering::SeqCst);
        self.last_checkpoint_transaction_id
            .store(checkpoint.last_applied_transaction_id, Ordering::SeqCst);
        self.uncheckpointed_commits.store(0, Ordering::SeqCst);
        self.log_epoch.store(new_log_epoch, Ordering::SeqCst);
        self.catalog_version.fetch_add(1, Ordering::SeqCst);
        self.write_locks.lock().clear();
        self.wait_for_graph.lock().clear();
        self.write_lock_condvar.notify_all();

        Ok(checkpoint.last_applied_transaction_id)
    }

    fn prune_horizon_transaction_id(&self, fallback_transaction_id: u64) -> u64 {
        self.transaction_contexts
            .read()
            .values()
            .filter(|context| context.isolation_level == IsolationLevel::RepeatableRead)
            .map(|context| context.snapshot_transaction_id)
            .min()
            .unwrap_or(fallback_transaction_id)
    }

    fn build_transaction_catalog_view(
        &self,
        context: &TransactionContext,
    ) -> Result<Catalog, ProtocolError> {
        let visible_transaction_id = match context.isolation_level {
            IsolationLevel::RepeatableRead => context.snapshot_transaction_id,
            IsolationLevel::ReadCommitted => {
                self.last_committed_transaction_id.load(Ordering::SeqCst)
            }
        };
        let mut view = self.catalog.read().materialize_all_rows().map_err(map_catalog_error)?;
        view.retain_visible_rows(visible_transaction_id);
        for mutation in &context.pending_mutations {
            apply_mutation_with_transaction_id(&mut view, mutation, context.transaction_id)
                .map_err(|error| {
                    ProtocolError::new(
                        1105,
                        SQLSTATE_GENERAL_ERROR,
                        format!("failed to build transaction view: {error}"),
                    )
                })?;
        }
        Ok(view)
    }

    fn acquire_statement_locks(
        &self,
        session: &SessionState,
        mutations: &[Mutation],
    ) -> Result<Vec<String>, ProtocolError> {
        let lock_requests = self.resolve_lock_requests(session, mutations)?;
        if lock_requests.is_empty() {
            return Ok(Vec::new());
        }

        let deadline = Instant::now() + self.lock_wait_timeout;
        let mut locks = self.write_locks.lock();

        loop {
            if let Some((conflict_key, owners)) = lock_requests.iter().find_map(|request| {
                let owners = conflicting_owners(locks.get(&request.key), request, session.session_id);
                (!owners.is_empty()).then(|| (request.key.clone(), owners))
            }) {
                for owner in owners {
                    self.note_wait_dependency(session.session_id, owner)?;
                }
                let now = Instant::now();
                if now >= deadline {
                    self.clear_wait_dependencies(session.session_id);
                    return Err(lock_conflict_error(&conflict_key));
                }
                let wait_result = self
                    .write_lock_condvar
                    .wait_for(&mut locks, deadline.saturating_duration_since(now));
                if wait_result.timed_out() {
                    self.clear_wait_dependencies(session.session_id);
                    return Err(lock_conflict_error(&conflict_key));
                }
                self.clear_wait_dependencies(session.session_id);
                continue;
            }

            let mut newly_acquired = Vec::new();
            for request in &lock_requests {
                let lock = locks.entry(request.key.clone()).or_default();
                if apply_lock_request(lock, request.mode, session.session_id) {
                    newly_acquired.push(request.key.clone());
                }
            }
            self.clear_wait_dependencies(session.session_id);
            return Ok(newly_acquired);
        }
    }

    fn release_write_locks(&self, session_id: u64, lock_keys: &[String]) {
        if lock_keys.is_empty() {
            return;
        }

        let mut locks = self.write_locks.lock();
        for lock_key in lock_keys {
            let should_remove = if let Some(lock) = locks.get_mut(lock_key) {
                if lock.exclusive_owner == Some(session_id) {
                    lock.exclusive_owner = None;
                }
                lock.shared_owners.remove(&session_id);
                lock.exclusive_owner.is_none() && lock.shared_owners.is_empty()
            } else {
                false
            };
            if should_remove {
                locks.remove(lock_key);
            }
        }
        drop(locks);
        self.clear_wait_dependencies(session_id);
        self.write_lock_condvar.notify_all();
    }

    fn release_gap_locks(&self, session_id: u64) {
        let mut gaps = self.gap_locks.lock();
        gaps.retain(|g| g.session_id != session_id);
    }

    /// Acquire gap locks for a SELECT range scan under REPEATABLE READ.
    fn acquire_gap_locks_for_scan(
        &self,
        session: &SessionState,
        schema: &str,
        table: &str,
        predicates: &[RowPredicate],
    ) {
        if session.isolation_level != IsolationLevel::RepeatableRead || !session.in_transaction {
            return;
        }
        let mut gaps = self.gap_locks.lock();
        for predicate in predicates {
            let (lower, upper) = match predicate.operator {
                StoragePredicateOperator::Eq => {
                    (Some(predicate.value.clone()), Some(predicate.value.clone()))
                }
                StoragePredicateOperator::Gt | StoragePredicateOperator::Gte => {
                    (Some(predicate.value.clone()), None)
                }
                StoragePredicateOperator::Lt | StoragePredicateOperator::Lte => {
                    (None, Some(predicate.value.clone()))
                }
                StoragePredicateOperator::Like
                | StoragePredicateOperator::NotLike
                | StoragePredicateOperator::IsNull
                | StoragePredicateOperator::IsNotNull
                | StoragePredicateOperator::NotEq => continue,
            };
            gaps.push(GapLock {
                schema: schema.to_ascii_lowercase(),
                table: table.to_ascii_lowercase(),
                column: predicate.column.to_ascii_lowercase(),
                lower_bound: lower,
                upper_bound: upper,
                session_id: session.session_id,
            });
        }
    }

    /// Check whether a proposed INSERT would conflict with any held gap lock.
    fn check_gap_lock_conflict(
        &self,
        session: &SessionState,
        schema: &str,
        table: &str,
        columns: &[ColumnCatalog],
        values: &[String],
    ) -> Result<(), ProtocolError> {
        let gaps = self.gap_locks.lock();
        let schema_lower = schema.to_ascii_lowercase();
        let table_lower = table.to_ascii_lowercase();
        for gap in gaps.iter() {
            if gap.session_id == session.session_id {
                continue;
            }
            if gap.schema != schema_lower || gap.table != table_lower {
                continue;
            }
            let col_idx = columns
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(&gap.column));
            let Some(col_idx) = col_idx else {
                continue;
            };
            let Some(value) = values.get(col_idx) else {
                continue;
            };
            let in_range = match (&gap.lower_bound, &gap.upper_bound) {
                (Some(lo), Some(hi)) => value >= lo && value <= hi,
                (Some(lo), None) => value >= lo,
                (None, Some(hi)) => value <= hi,
                (None, None) => true,
            };
            if in_range {
                return Err(ProtocolError::new(
                    1213,
                    SQLSTATE_SERIALIZATION_FAILURE,
                    format!(
                        "Gap lock conflict: INSERT into '{}.{}' blocked by a gap lock on column '{}' held by session {}",
                        schema, table, gap.column, gap.session_id
                    ),
                ));
            }
        }
        Ok(())
    }

    fn note_wait_dependency(&self, waiter: u64, owner: u64) -> Result<(), ProtocolError> {
        let mut graph = self.wait_for_graph.lock();
        graph.entry(waiter).or_default().insert(owner);
        if wait_graph_has_path(&graph, owner, waiter) {
            graph.entry(waiter).or_default().remove(&owner);
            if graph.get(&waiter).is_some_and(BTreeSet::is_empty) {
                graph.remove(&waiter);
            }
            return Err(deadlock_error());
        }
        Ok(())
    }

    fn clear_wait_dependencies(&self, session_id: u64) {
        let mut graph = self.wait_for_graph.lock();
        graph.remove(&session_id);
        for owners in graph.values_mut() {
            owners.remove(&session_id);
        }
    }

    fn resolve_lock_requests(
        &self,
        session: &SessionState,
        mutations: &[Mutation],
    ) -> Result<Vec<LockRequest>, ProtocolError> {
        let mut requests = BTreeMap::new();
        for mutation in mutations {
            match mutation {
                Mutation::CreateDatabase { name } | Mutation::DropDatabase { name } => {
                    merge_lock_request(
                        &mut requests,
                        format!("db:{}", name.to_ascii_lowercase()),
                        LockMode::Exclusive,
                    );
                }
                Mutation::CreateUser { username, .. }
                | Mutation::AlterUser { username, .. }
                | Mutation::DropUser { username } => {
                    merge_lock_request(
                        &mut requests,
                        format!("user:{}", username.to_ascii_lowercase()),
                        LockMode::Exclusive,
                    );
                }
                Mutation::CreateTable { schema, table, .. }
                | Mutation::DropTable { schema, table }
                | Mutation::TruncateTable { schema, table }
                | Mutation::AlterTableRenameColumn { schema, table, .. }
                | Mutation::CreateIndex { schema, table, .. }
                | Mutation::DropIndex { schema, table, .. } => {
                    merge_lock_request(
                        &mut requests,
                        table_lock_key(schema, table),
                        LockMode::Exclusive,
                    );
                }
                // Online DDL: metadata-only changes use shared lock to allow concurrent reads
                Mutation::AlterTableAddColumn { schema, table, .. }
                | Mutation::AlterTableModifyColumn { schema, table, .. }
                | Mutation::AlterTableSetColumnDefault { schema, table, .. }
                | Mutation::AlterTableDropColumn { schema, table, .. }
                | Mutation::AlterTableComment { schema, table, .. } => {
                    merge_lock_request(
                        &mut requests,
                        table_lock_key(schema, table),
                        LockMode::Shared,
                    );
                }
                Mutation::RenameTable {
                    schema,
                    table,
                    new_schema,
                    new_table,
                } => {
                    merge_lock_request(
                        &mut requests,
                        table_lock_key(schema, table),
                        LockMode::Exclusive,
                    );
                    merge_lock_request(
                        &mut requests,
                        table_lock_key(new_schema, new_table),
                        LockMode::Exclusive,
                    );
                }
                Mutation::InsertRow { schema, table, .. } => {
                    merge_lock_request(
                        &mut requests,
                        table_lock_key(schema, table),
                        LockMode::Shared,
                    );
                }
                Mutation::UpdateRows {
                    schema,
                    table,
                    predicates,
                    limit,
                    ..
                }
                | Mutation::DeleteRows {
                    schema,
                    table,
                    predicates,
                    limit,
                } => {
                    for request in self.resolve_row_mutation_lock_requests(
                        session,
                        schema,
                        table,
                        predicates,
                        *limit,
                    )? {
                        merge_lock_request(&mut requests, request.key, request.mode);
                    }
                }
                Mutation::GrantPrivilege { username, .. }
                | Mutation::RevokePrivilege { username, .. } => {
                    merge_lock_request(
                        &mut requests,
                        format!("user:{}", username.to_ascii_lowercase()),
                        LockMode::Exclusive,
                    );
                }
                Mutation::CreateProcedure { database, name, .. }
                | Mutation::DropProcedure { database, name, .. } => {
                    merge_lock_request(
                        &mut requests,
                        format!("procedure:{}.{}", database.to_ascii_lowercase(), name.to_ascii_lowercase()),
                        LockMode::Exclusive,
                    );
                }
                Mutation::CreateTrigger { database, name, .. }
                | Mutation::DropTrigger { database, name, .. } => {
                    merge_lock_request(
                        &mut requests,
                        format!("trigger:{}.{}", database.to_ascii_lowercase(), name.to_ascii_lowercase()),
                        LockMode::Exclusive,
                    );
                }
                Mutation::CreateEvent { database, name, .. }
                | Mutation::DropEvent { database, name, .. } => {
                    merge_lock_request(
                        &mut requests,
                        format!("event:{}.{}", database.to_ascii_lowercase(), name.to_ascii_lowercase()),
                        LockMode::Exclusive,
                    );
                }
            }
        }
        Ok(requests
            .into_iter()
            .map(|(key, mode)| LockRequest { key, mode })
            .collect())
    }

    fn resolve_row_mutation_lock_requests(
        &self,
        session: &SessionState,
        schema: &str,
        table: &str,
        predicates: &[RowPredicate],
        limit: Option<usize>,
    ) -> Result<Vec<LockRequest>, ProtocolError> {
        if predicates.is_empty() && limit.is_none() {
            return Ok(vec![LockRequest {
                key: table_lock_key(schema, table),
                mode: LockMode::Exclusive,
            }]);
        }

        let matched_row_ids: Vec<u64> = self.read_catalog(session, |catalog| {
            let scan = catalog
                .scan_rows_with_predicates(schema, table, predicates)
                .map_err(map_catalog_error)?;
            let mut ids: Vec<u64> = scan.table.rows.into_iter().map(|row| row.row_id).collect();
            if let Some(limit) = limit {
                ids.truncate(limit);
            }
            Ok(ids)
        })?;
        if matched_row_ids.is_empty() {
            return Ok(Vec::new());
        }

        let mut requests = vec![LockRequest {
            key: table_lock_key(schema, table),
            mode: LockMode::Shared,
        }];
        requests.extend(matched_row_ids.into_iter().map(|row_id| LockRequest {
            key: row_lock_key(schema, table, row_id),
            mode: LockMode::Exclusive,
        }));
        Ok(requests)
    }
}

pub fn execute_query(
    state: &ServerState,
    session: &mut SessionState,
    sql: &str,
) -> Result<ExecutionOutcome, ProtocolError> {
    match parse_minimal(sql) {
        // ── Tiny inline arms ─────────────────────────────────────────────
        MinimalStatement::Explain { statement } => Ok(ExecutionOutcome::Resultset(
            explain_statement(state, session, statement.as_ref())?,
        )),
        MinimalStatement::SelectOne => Ok(ExecutionOutcome::Resultset(TextResultset {
            columns: vec![ColumnDefinition::int64(
                session.current_schema.clone().unwrap_or_default(),
                "",
                "1",
            )],
            rows: vec![vec![Some("1".to_string())]],
        })),
        MinimalStatement::SelectTxIsolation => Ok(ExecutionOutcome::Resultset(TextResultset {
            columns: vec![ColumnDefinition::string("", "", "@@tx_isolation")],
            rows: vec![vec![Some(session.isolation_level.as_mysql_name().to_string())]],
        })),

        // ── Transaction / Backup ─────────────────────────────────────────
        stmt @ (MinimalStatement::Begin
            | MinimalStatement::Commit
            | MinimalStatement::Rollback
            | MinimalStatement::Savepoint { .. }
            | MinimalStatement::RollbackToSavepoint { .. }
            | MinimalStatement::ReleaseSavepoint { .. }
            | MinimalStatement::Checkpoint
            | MinimalStatement::BackupTo { .. }
            | MinimalStatement::InspectBackup { .. }
            | MinimalStatement::RestoreFrom { .. }
            | MinimalStatement::SetSessionIsolationLevel { .. }) =>
            cmd_txn::handle(state, session, sql, stmt),

        // ── DDL ──────────────────────────────────────────────────────────
        stmt @ (MinimalStatement::CreateIndex { .. }
            | MinimalStatement::DropIndex { .. }
            | MinimalStatement::CreateDatabase { .. }
            | MinimalStatement::DropDatabase { .. }
            | MinimalStatement::CreateUser { .. }
            | MinimalStatement::AlterUser { .. }
            | MinimalStatement::DropUser { .. }
            | MinimalStatement::AlterTable { .. }
            | MinimalStatement::RenameTable { .. }
            | MinimalStatement::CreateTable { .. }
            | MinimalStatement::CreateTableLike { .. }
            | MinimalStatement::DropTable { .. }
            | MinimalStatement::TruncateTable { .. }
            | MinimalStatement::CreateView { .. }
            | MinimalStatement::DropView { .. }) =>
            cmd_ddl::handle(state, session, sql, stmt),

        // ── DML ──────────────────────────────────────────────────────────
        stmt @ (MinimalStatement::InsertInto { .. }
            | MinimalStatement::SelectAllFrom { .. }
            | MinimalStatement::Update { .. }
            | MinimalStatement::DeleteFrom { .. }
            | MinimalStatement::Union { .. }) =>
            cmd_dml::handle(state, session, sql, stmt),

        // ── SHOW ─────────────────────────────────────────────────────────
        stmt @ (MinimalStatement::ShowDatabases { .. }
            | MinimalStatement::ShowTableStatus { .. }
            | MinimalStatement::ShowTables { .. }
            | MinimalStatement::ShowUsers { .. }
            | MinimalStatement::ShowGrants { .. }
            | MinimalStatement::ShowCreateUser { .. }
            | MinimalStatement::ShowHealth
            | MinimalStatement::ShowLocks
            | MinimalStatement::ShowTransactions
            | MinimalStatement::ShowProcesslist
            | MinimalStatement::ShowStatus { .. }
            | MinimalStatement::ShowVariables { .. }
            | MinimalStatement::ShowEngines
            | MinimalStatement::ShowColumns { .. }
            | MinimalStatement::DescribeTable { .. }
            | MinimalStatement::ShowCreateDatabase { .. }
            | MinimalStatement::ShowCreateTable { .. }
            | MinimalStatement::ShowIndexes { .. }
            | MinimalStatement::CheckTable { .. }
            | MinimalStatement::AnalyzeTable { .. }
            | MinimalStatement::OptimizeTable { .. }
            | MinimalStatement::ShowEngineStatus
            | MinimalStatement::ShowWarnings
            | MinimalStatement::ShowCollation { .. }
            | MinimalStatement::ShowCharacterSet { .. }
            | MinimalStatement::ShowFullTables { .. }
            | MinimalStatement::ShowFullColumns { .. }
            | MinimalStatement::ShowProcedureStatus { .. }
            | MinimalStatement::ShowFunctionStatus { .. }
            | MinimalStatement::ShowCreateProcedure { .. }
            | MinimalStatement::ShowCreateFunction { .. }
            | MinimalStatement::ShowTriggers { .. }
            | MinimalStatement::ShowCreateTrigger { .. }
            | MinimalStatement::ShowEvents { .. }
            | MinimalStatement::ShowMasterStatus
            | MinimalStatement::ShowBinlogEvents { .. }
            | MinimalStatement::ShowMetrics { .. }
            | MinimalStatement::ShowAuditLog { .. }
            | MinimalStatement::ShowCreateView { .. }) =>
            cmd_show::handle(state, session, sql, stmt),

        // ── DCL ──────────────────────────────────────────────────────────
        stmt @ (MinimalStatement::UseDatabase { .. }
            | MinimalStatement::Grant { .. }
            | MinimalStatement::Revoke { .. }) =>
            cmd_dcl::handle(state, session, sql, stmt),

        // ── Session / Connection ──────────────────────────────────────────
        stmt @ (MinimalStatement::KillConnection { .. }
            | MinimalStatement::FlushLogs
            | MinimalStatement::FlushTables
            | MinimalStatement::FlushPrivileges
            | MinimalStatement::SetNames { .. }
            | MinimalStatement::SetCharacterSet { .. }
            | MinimalStatement::SelectVersion
            | MinimalStatement::SelectDatabase
            | MinimalStatement::SelectCurrentUser
            | MinimalStatement::SelectConnectionId
            | MinimalStatement::SetVariable { .. }
            | MinimalStatement::SetAutocommit { .. }
            | MinimalStatement::SelectSystemVariables { .. }
            | MinimalStatement::Delimiter { .. }
            | MinimalStatement::ResetMaster
            | MinimalStatement::PurgeBinlogTo { .. }) =>
            cmd_session::handle(state, session, sql, stmt),

        // ── Stored objects ────────────────────────────────────────────────
        stmt @ (MinimalStatement::CreateProcedure { .. }
            | MinimalStatement::CreateFunction { .. }
            | MinimalStatement::DropProcedure { .. }
            | MinimalStatement::DropFunction { .. }
            | MinimalStatement::CallProcedure { .. }
            | MinimalStatement::CreateTrigger { .. }
            | MinimalStatement::DropTrigger { .. }
            | MinimalStatement::CreateEvent { .. }
            | MinimalStatement::DropEvent { .. }
            | MinimalStatement::AlterEvent { .. }) =>
            cmd_stored::handle(state, session, sql, stmt),

        // ── From-less SELECT expressions ────────────────────────────────
        MinimalStatement::SelectExpr { expressions } => {
            let empty_columns: Vec<fydb_storage::ColumnCatalog> = vec![];
            let dummy_row = fydb_storage::Row { row_id: 0, values: vec![], created_transaction_id: 0, deleted_transaction_id: None, previous_version_row_id: None, lsn: 0 };
            let mut col_defs = Vec::new();
            let mut row_vals = Vec::new();
            for (expr, alias) in &expressions {
                let display = alias
                    .clone()
                    .unwrap_or_else(|| exprs::format_expr_label(expr));
                col_defs.push(fydb_protocol::ColumnDefinition::string("", "", &display));
                let val = exprs::evaluate_expr(expr, &empty_columns, &dummy_row);
                row_vals.push(val);
            }
            Ok(ExecutionOutcome::Resultset(fydb_protocol::TextResultset {
                columns: col_defs,
                rows: vec![row_vals],
            }))
        }

        // ── Unsupported ──────────────────────────────────────────────────
        MinimalStatement::Unsupported(statement) => Err(ProtocolError::new(
            1235,
            SQLSTATE_NOT_SUPPORTED,
            format!(
                "FYDB bootstrap engine does not support '{}' yet",
                statement.raw_sql
            ),
        )),
    }
}

pub fn session_status_flags(session: &SessionState) -> StatusFlags {
    let mut flags = StatusFlags::empty();
    if session.in_transaction {
        flags |= StatusFlags::IN_TRANS;
    }
    if session.autocommit {
        flags |= StatusFlags::AUTOCOMMIT;
    }
    flags
}

#[cfg(test)]
mod tests;
