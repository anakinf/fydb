use std::collections::HashMap;

/// Entry in the prepared statement cache: SQL template plus the placeholder count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedStatement {
    pub sql: String,
    pub param_count: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionPhase {
    Handshake,
    AuthPending,
    Ready,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsolationLevel {
    ReadCommitted,
    RepeatableRead,
}

impl IsolationLevel {
    pub fn as_mysql_name(self) -> &'static str {
        match self {
            Self::ReadCommitted => "READ-COMMITTED",
            Self::RepeatableRead => "REPEATABLE-READ",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionState {
    pub session_id: u64,
    pub connection_id: u32,
    pub authenticated_user: Option<String>,
    pub current_schema: Option<String>,
    pub autocommit: bool,
    pub in_transaction: bool,
    pub isolation_level: IsolationLevel,
    pub phase: ConnectionPhase,
    // Prepared statement cache: stmt_id -> PreparedStatement
    prepared_statements: HashMap<u32, PreparedStatement>,
    next_stmt_id: u32,
    // Warning stack for SHOW WARNINGS
    pub warnings: Vec<(String, u16, String)>,
}

impl SessionState {
    pub fn new(connection_id: u32) -> Self {
        Self {
            session_id: u64::from(connection_id),
            connection_id,
            authenticated_user: None,
            current_schema: None,
            autocommit: true,
            in_transaction: false,
            isolation_level: IsolationLevel::RepeatableRead,
            phase: ConnectionPhase::AuthPending,
            prepared_statements: HashMap::new(),
            next_stmt_id: 1,
            warnings: Vec::new(),
        }
    }

    pub fn mark_ready(&mut self, user: impl Into<String>, schema: Option<String>) {
        self.authenticated_user = Some(user.into());
        self.current_schema = schema;
        self.phase = ConnectionPhase::Ready;
    }

    pub fn set_schema(&mut self, schema: impl Into<String>) {
        self.current_schema = Some(schema.into());
    }

    pub fn begin_transaction(&mut self) {
        self.in_transaction = true;
    }

    pub fn finish_transaction(&mut self) {
        self.in_transaction = false;
    }

    pub fn set_isolation_level(&mut self, isolation_level: IsolationLevel) {
        self.isolation_level = isolation_level;
    }

    // ── Prepared Statement Cache ──

    /// Register a SQL string for prepared execution, returning the assigned statement ID.
    /// Counts `?` placeholders (outside quotes) for binary parameter binding.
    pub fn prepare_statement(&mut self, sql: String) -> u32 {
        let param_count = count_placeholders(&sql);
        let id = self.next_stmt_id;
        self.next_stmt_id = self.next_stmt_id.wrapping_add(1);
        if self.next_stmt_id == 0 {
            self.next_stmt_id = 1; // 0 is not a valid stmt id
        }
        self.prepared_statements.insert(id, PreparedStatement { sql, param_count });
        id
    }

    /// Look up the SQL text for a previously prepared statement.
    pub fn get_prepared_statement(&self, stmt_id: u32) -> Option<&str> {
        self.prepared_statements.get(&stmt_id).map(|s| s.sql.as_str())
    }

    /// Look up the full PreparedStatement entry (including param count).
    pub fn get_prepared_statement_entry(&self, stmt_id: u32) -> Option<&PreparedStatement> {
        self.prepared_statements.get(&stmt_id)
    }

    /// Remove a prepared statement from the cache.
    pub fn close_prepared_statement(&mut self, stmt_id: u32) {
        self.prepared_statements.remove(&stmt_id);
    }

    /// Reset cursor state for a prepared statement (no-op for now, but clears warnings).
    pub fn reset_prepared_statement(&mut self, stmt_id: u32) -> bool {
        self.prepared_statements.contains_key(&stmt_id)
    }

    // ── Warning Stack ──

    /// Push a warning onto the session warning stack.
    pub fn push_warning(&mut self, level: &str, code: u16, message: &str) {
        self.warnings.push((level.to_string(), code, message.to_string()));
    }

    /// Take and clear the warning stack, returning the accumulated warnings.
    pub fn take_warnings(&mut self) -> Vec<(String, u16, String)> {
        std::mem::take(&mut self.warnings)
    }

    /// Return the number of pending warnings.
    pub fn warning_count(&self) -> usize {
        self.warnings.len()
    }
}

/// Count `?` placeholders in a SQL string, ignoring those inside quoted strings.
fn count_placeholders(sql: &str) -> u16 {
    let mut count = 0u16;
    let mut in_quote: Option<char> = None;
    let mut chars = sql.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(q) = in_quote {
            if ch == '\\' {
                chars.next(); // skip escaped char
            } else if ch == q {
                in_quote = None;
            }
        } else {
            match ch {
                '\'' | '"' | '`' => in_quote = Some(ch),
                '?' => count = count.saturating_add(1),
                _ => {}
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::{ConnectionPhase, IsolationLevel, SessionState};

    #[test]
    fn new_session_starts_in_auth_pending() {
        let session = SessionState::new(42);
        assert_eq!(session.phase, ConnectionPhase::AuthPending);
        assert!(session.autocommit);
        assert_eq!(session.authenticated_user, None);
        assert_eq!(session.isolation_level, IsolationLevel::RepeatableRead);
    }

    #[test]
    fn mark_ready_updates_user_and_schema() {
        let mut session = SessionState::new(42);
        session.mark_ready("root", Some("system".to_string()));
        assert_eq!(session.phase, ConnectionPhase::Ready);
        assert_eq!(session.authenticated_user.as_deref(), Some("root"));
        assert_eq!(session.current_schema.as_deref(), Some("system"));
    }

    #[test]
    fn isolation_level_can_be_updated() {
        let mut session = SessionState::new(42);
        session.set_isolation_level(IsolationLevel::ReadCommitted);
        assert_eq!(session.isolation_level, IsolationLevel::ReadCommitted);
        assert_eq!(session.isolation_level.as_mysql_name(), "READ-COMMITTED");
    }

    // ── Prepared Statement Cache Tests ──

    #[test]
    fn prepare_and_get_statement() {
        let mut session = SessionState::new(1);
        let id = session.prepare_statement("SELECT * FROM t".to_string());
        assert_eq!(session.get_prepared_statement(id), Some("SELECT * FROM t"));
    }

    #[test]
    fn prepare_returns_unique_ids() {
        let mut session = SessionState::new(1);
        let id1 = session.prepare_statement("SELECT 1".to_string());
        let id2 = session.prepare_statement("SELECT 2".to_string());
        assert_ne!(id1, id2, "prepared statement IDs should be unique");
    }

    #[test]
    fn close_removes_statement() {
        let mut session = SessionState::new(1);
        let id = session.prepare_statement("SELECT 1".to_string());
        assert!(session.get_prepared_statement(id).is_some());
        session.close_prepared_statement(id);
        assert!(session.get_prepared_statement(id).is_none());
    }

    #[test]
    fn reset_returns_true_for_existing_statement() {
        let mut session = SessionState::new(1);
        let id = session.prepare_statement("SELECT 1".to_string());
        assert!(session.reset_prepared_statement(id));
        assert!(!session.reset_prepared_statement(9999));
    }

    #[test]
    fn get_nonexistent_statement_returns_none() {
        let session = SessionState::new(1);
        assert!(session.get_prepared_statement(42).is_none());
    }

    // ── Warning Stack Tests ──

    #[test]
    fn warnings_start_empty() {
        let session = SessionState::new(1);
        assert_eq!(session.warning_count(), 0);
    }

    #[test]
    fn push_and_take_warnings() {
        let mut session = SessionState::new(1);
        session.push_warning("Warning", 1193, "Unknown variable 'x'");
        session.push_warning("Note", 1003, "Query was rewritten");
        assert_eq!(session.warning_count(), 2);

        let warnings = session.take_warnings();
        assert_eq!(warnings.len(), 2);
        assert_eq!(warnings[0], ("Warning".to_string(), 1193, "Unknown variable 'x'".to_string()));
        assert_eq!(warnings[1], ("Note".to_string(), 1003, "Query was rewritten".to_string()));

        // After take, should be empty
        assert_eq!(session.warning_count(), 0);
    }
}
