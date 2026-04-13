//! Security hardening: audit logging and password policies.

use std::fmt;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

// ─────────────────── Audit Log ───────────────────

/// Audit event types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditAction {
    Connect,
    Disconnect,
    ConnectFailed,
    Query,
    CreateUser,
    AlterUser,
    DropUser,
    Grant,
    Revoke,
    CreateDatabase,
    DropDatabase,
    CreateTable,
    DropTable,
    AlterTable,
    Backup,
    Restore,
}

impl fmt::Display for AuditAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

/// A single audit log entry.
#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub timestamp: u64,
    pub session_id: u64,
    pub user: String,
    pub host: String,
    pub action: AuditAction,
    pub schema: Option<String>,
    pub object: Option<String>,
    pub success: bool,
    pub detail: String,
}

/// In-memory ring buffer for audit entries (also emits to tracing).
pub struct AuditLog {
    entries: Mutex<Vec<AuditEntry>>,
    capacity: usize,
    enabled: bool,
}

impl AuditLog {
    pub fn new(capacity: usize, enabled: bool) -> Self {
        Self {
            entries: Mutex::new(Vec::with_capacity(capacity.min(10_000))),
            capacity,
            enabled,
        }
    }

    pub fn record(&self, entry: AuditEntry) {
        if !self.enabled {
            return;
        }
        tracing::info!(
            audit_action = %entry.action,
            audit_user = %entry.user,
            audit_session = entry.session_id,
            audit_success = entry.success,
            audit_detail = %entry.detail,
            "audit"
        );
        let mut entries = self.entries.lock().unwrap();
        if entries.len() >= self.capacity {
            entries.remove(0);
        }
        entries.push(entry);
    }

    pub fn record_simple(
        &self,
        session_id: u64,
        user: &str,
        host: &str,
        action: AuditAction,
        success: bool,
        detail: &str,
    ) {
        self.record(AuditEntry {
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            session_id,
            user: user.to_string(),
            host: host.to_string(),
            action,
            schema: None,
            object: None,
            success,
            detail: detail.to_string(),
        });
    }

    /// Retrieve recent audit entries (newest first).
    pub fn recent(&self, limit: usize) -> Vec<AuditEntry> {
        let entries = self.entries.lock().unwrap();
        entries.iter().rev().take(limit).cloned().collect()
    }

    /// Total entries recorded in this session.
    pub fn count(&self) -> usize {
        self.entries.lock().unwrap().len()
    }
}

// ─────────────────── Password Policy ───────────────────

/// Password policy configuration.
#[derive(Debug, Clone)]
pub struct PasswordPolicy {
    pub min_length: usize,
    pub require_uppercase: bool,
    pub require_lowercase: bool,
    pub require_digit: bool,
    pub require_special: bool,
}

impl Default for PasswordPolicy {
    fn default() -> Self {
        Self {
            min_length: 8,
            require_uppercase: true,
            require_lowercase: true,
            require_digit: true,
            require_special: false,
        }
    }
}

impl PasswordPolicy {
    /// Validate a plaintext password against the policy.
    /// Returns `Ok(())` or an error message.
    pub fn validate(&self, password: &str) -> Result<(), String> {
        if password.len() < self.min_length {
            return Err(format!(
                "Password must be at least {} characters long",
                self.min_length
            ));
        }
        if self.require_uppercase && !password.chars().any(|c| c.is_uppercase()) {
            return Err("Password must contain at least one uppercase letter".to_string());
        }
        if self.require_lowercase && !password.chars().any(|c| c.is_lowercase()) {
            return Err("Password must contain at least one lowercase letter".to_string());
        }
        if self.require_digit && !password.chars().any(|c| c.is_ascii_digit()) {
            return Err("Password must contain at least one digit".to_string());
        }
        if self.require_special && !password.chars().any(|c| !c.is_alphanumeric()) {
            return Err("Password must contain at least one special character".to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_log_records_and_retrieves() {
        let log = AuditLog::new(100, true);
        log.record_simple(1, "root", "127.0.0.1", AuditAction::Connect, true, "connected");
        log.record_simple(1, "root", "127.0.0.1", AuditAction::Query, true, "SELECT 1");
        assert_eq!(log.count(), 2);
        let recent = log.recent(10);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].action, AuditAction::Query);
    }

    #[test]
    fn audit_log_respects_capacity() {
        let log = AuditLog::new(2, true);
        log.record_simple(1, "root", "localhost", AuditAction::Query, true, "q1");
        log.record_simple(1, "root", "localhost", AuditAction::Query, true, "q2");
        log.record_simple(1, "root", "localhost", AuditAction::Query, true, "q3");
        assert_eq!(log.count(), 2);
        let recent = log.recent(10);
        assert_eq!(recent[0].detail, "q3");
    }

    #[test]
    fn audit_log_disabled_skips_recording() {
        let log = AuditLog::new(100, false);
        log.record_simple(1, "root", "localhost", AuditAction::Query, true, "q1");
        assert_eq!(log.count(), 0);
    }

    #[test]
    fn password_policy_validates_length() {
        let policy = PasswordPolicy { min_length: 8, ..Default::default() };
        assert!(policy.validate("Abcdef1").is_err());
        assert!(policy.validate("Abcdef12").is_ok());
    }

    #[test]
    fn password_policy_validates_uppercase() {
        let policy = PasswordPolicy { require_uppercase: true, ..Default::default() };
        assert!(policy.validate("abcdefg1").is_err());
        assert!(policy.validate("Abcdefg1").is_ok());
    }

    #[test]
    fn password_policy_validates_digit() {
        let policy = PasswordPolicy { require_digit: true, ..Default::default() };
        assert!(policy.validate("Abcdefgh").is_err());
        assert!(policy.validate("Abcdefg1").is_ok());
    }

    #[test]
    fn password_policy_validates_special() {
        let policy = PasswordPolicy {
            require_special: true,
            ..Default::default()
        };
        assert!(policy.validate("Abcdefg1").is_err());
        assert!(policy.validate("Abcdef1!").is_ok());
    }
}
