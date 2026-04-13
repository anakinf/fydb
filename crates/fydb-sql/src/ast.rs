#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementKind {
    Select,
    Set,
    Insert,
    Update,
    Delete,
    Create,
    Alter,
    Drop,
    Show,
    Explain,
    Begin,
    Commit,
    Rollback,
    Savepoint,
    Release,
    Checkpoint,
    Use,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedStatement {
    pub raw_sql: String,
    pub kind: StatementKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectName {
    pub schema: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnSpec {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default_value: Option<String>,
    pub primary_key: bool,
    pub auto_increment: bool,
    pub unique: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignment {
    pub column: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Predicate {
    pub column: String,
    pub operator: PredicateOperator,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderBy {
    pub column: String,
    pub descending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectProjection {
    pub position: usize,
    pub name: String,
    pub alias: Option<String>,
    /// Optional computed expression (CASE, function call, arithmetic).
    /// When present, `name` is the display label.
    pub expr: Option<Expr>,
}

/// A SQL expression that can appear in a SELECT list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    /// A column reference: `col` or `table.col`.
    Column(String),
    /// A string or numeric literal.
    Literal(String),
    /// NULL literal.
    Null,
    /// `CASE WHEN cond THEN val [WHEN ...] [ELSE val] END`
    Case {
        when_clauses: Vec<(Box<Expr>, Box<Expr>)>,
        else_clause: Option<Box<Expr>>,
    },
    /// Binary arithmetic: `+`, `-`, `*`, `/`, `%`.
    BinaryOp {
        left: Box<Expr>,
        op: BinaryOperator,
        right: Box<Expr>,
    },
    /// Comparison for CASE WHEN conditions.
    Compare {
        left: Box<Expr>,
        op: PredicateOperator,
        right: Box<Expr>,
    },
    /// Boolean AND / OR for CASE conditions.
    BoolOp {
        left: Box<Expr>,
        op: BoolOperator,
        right: Box<Expr>,
    },
    /// IS NULL / IS NOT NULL
    IsNull { expr: Box<Expr>, negated: bool },
    /// A function call: `UPPER(col)`, `CONCAT(a, b)`, etc.
    Function { name: String, args: Vec<Expr> },
    /// Unary minus: `-expr`.
    Negate(Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOperator {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoolOperator {
    And,
    Or,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectJoinType {
    Inner,
    Left,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectJoin {
    pub name: ObjectName,
    pub alias: Option<String>,
    pub join_type: SelectJoinType,
    pub left_column: String,
    pub right_column: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectAggregate {
    CountAll,
    CountColumn(String),
    Min(String),
    Max(String),
    Sum(String),
    Avg(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectAggregateItem {
    pub position: usize,
    pub aggregate: SelectAggregate,
    pub alias: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateTableIndexSpec {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    pub fulltext: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColumnPosition {
    First,
    After(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlterTableAction {
    AddColumn {
        column: ColumnSpec,
        default_value: Option<String>,
        position: Option<ColumnPosition>,
    },
    ModifyColumn {
        column: ColumnSpec,
        position: Option<ColumnPosition>,
    },
    ChangeColumn {
        old_name: String,
        column: ColumnSpec,
        position: Option<ColumnPosition>,
    },
    AddPrimaryKey {
        columns: Vec<String>,
    },
    AddIndex {
        name: String,
        columns: Vec<String>,
        unique: bool,
    },
    DropPrimaryKey,
    DropIndex {
        name: String,
    },
    SetColumnDefault {
        column_name: String,
        default_value: String,
    },
    DropColumnDefault {
        column_name: String,
    },
    DropColumn {
        column_name: String,
    },
    RenameColumn {
        old_name: String,
        new_name: String,
    },
    RenameTo {
        new_name: ObjectName,
    },
    Comment {
        comment: String,
    },
    /// Table-level options: ENGINE, CHARACTER SET, COLLATE, COMMENT, etc.
    /// Only COMMENT is persisted; everything else is silently accepted.
    TableOptions {
        comment: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsolationLevelSpec {
    ReadCommitted,
    RepeatableRead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredicateOperator {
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

impl PredicateOperator {
    pub fn as_sql(self) -> &'static str {
        match self {
            Self::Eq => "=",
            Self::NotEq => "<>",
            Self::Lt => "<",
            Self::Lte => "<=",
            Self::Gt => ">",
            Self::Gte => ">=",
            Self::Like => "LIKE",
            Self::NotLike => "NOT LIKE",
            Self::IsNull => "IS NULL",
            Self::IsNotNull => "IS NOT NULL",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetScope {
    Session,
    Global,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemVariableRef {
    pub scope: SetScope,
    pub name: String,
    pub alias: Option<String>,
}

/// A subquery predicate embedded in a WHERE clause:
/// `column IN (SELECT ...)`, `column NOT IN (SELECT ...)`,
/// `EXISTS (SELECT ...)`, or `NOT EXISTS (SELECT ...)`,
/// or `column IN (val1, val2, ...)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubqueryPredicate {
    InSubquery {
        column: String,
        negated: bool,
        /// Original SQL text of the subquery (without surrounding parens).
        sql: String,
    },
    Exists {
        negated: bool,
        /// Original SQL text of the subquery (without surrounding parens).
        sql: String,
    },
    InList {
        column: String,
        negated: bool,
        values: Vec<String>,
    },
}

/// Partition definition for `CREATE TABLE ... PARTITION BY ...` syntax.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartitionByMethod {
    Range,
    List,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionByDef {
    pub name: String,
    pub boundary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionByClause {
    pub method: PartitionByMethod,
    pub column: String,
    pub partitions: Vec<PartitionByDef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MinimalStatement {
    Explain { statement: Box<MinimalStatement> },
    SelectOne,
    SelectTxIsolation,
    Begin,
    Commit,
    Rollback,
    Savepoint { name: String },
    RollbackToSavepoint { name: String },
    ReleaseSavepoint { name: String },
    Checkpoint,
    BackupTo { path: String },
    InspectBackup { path: String },
    RestoreFrom { path: String },
    ShowDatabases { like: Option<String> },
    ShowTables {
        database: Option<String>,
        like: Option<String>,
    },
    ShowTableStatus {
        database: Option<String>,
        like: Option<String>,
    },
    ShowUsers { like: Option<String> },
    ShowProcesslist,
    ShowGrants { username: Option<String> },
    ShowCreateUser { username: String },
    ShowHealth,
    ShowLocks,
    ShowTransactions,
    ShowStatus { like: Option<String> },
    ShowVariables { like: Option<String> },
    ShowEngines,
    KillConnection { connection_id: u64 },
    ShowColumns { name: ObjectName, like: Option<String> },
    DescribeTable {
        name: ObjectName,
        like: Option<String>,
    },
    ShowCreateDatabase { name: String },
    ShowCreateTable { name: ObjectName },
    ShowIndexes { name: ObjectName },
    CheckTable { name: ObjectName },
    AnalyzeTable { name: ObjectName },
    OptimizeTable { name: ObjectName },
    CreateIndex {
        name: String,
        table: ObjectName,
        columns: Vec<String>,
        unique: bool,
        if_not_exists: bool,
    },
    DropIndex {
        name: String,
        table: ObjectName,
        if_exists: bool,
    },
    SetSessionIsolationLevel { level: IsolationLevelSpec },
    CreateDatabase { name: String, if_not_exists: bool },
    DropDatabase { name: String, if_exists: bool },
    CreateUser {
        username: String,
        password: String,
        superuser: bool,
        if_not_exists: bool,
    },
    AlterUser {
        username: String,
        password: String,
        if_exists: bool,
    },
    DropUser {
        username: String,
        if_exists: bool,
    },
    AlterTable {
        name: ObjectName,
        action: AlterTableAction,
    },
    RenameTable {
        name: ObjectName,
        new_name: ObjectName,
    },
    UseDatabase { name: String },
    CreateTable {
        name: ObjectName,
        if_not_exists: bool,
        columns: Vec<ColumnSpec>,
        primary_key_columns: Vec<String>,
        indexes: Vec<CreateTableIndexSpec>,
        partition: Option<PartitionByClause>,
    },
    CreateTableLike {
        name: ObjectName,
        if_not_exists: bool,
        source: ObjectName,
    },
    DropTable { name: ObjectName, if_exists: bool },
    TruncateTable { name: ObjectName },
    InsertInto {
        name: ObjectName,
        replace: bool,
        ignore: bool,
        columns: Option<Vec<String>>,
        rows: Vec<Vec<String>>,
        on_duplicate_assignments: Vec<Assignment>,
    },
    SelectAllFrom {
        distinct: bool,
        selected_columns: Vec<SelectProjection>,
        aggregates: Vec<SelectAggregateItem>,
        name: ObjectName,
        base_alias: Option<String>,
        joins: Vec<SelectJoin>,
        predicates: Vec<Predicate>,
        subquery_predicates: Vec<SubqueryPredicate>,
        /// Additional OR groups: each group is AND-combined internally, OR'd with the main predicates.
        or_groups: Vec<(Vec<Predicate>, Vec<SubqueryPredicate>)>,
        group_by: Vec<String>,
        having: Vec<Predicate>,
        order_by: Vec<OrderBy>,
        limit: Option<usize>,
    },
    /// `SELECT ... UNION [ALL] SELECT ...`
    Union {
        left: Box<MinimalStatement>,
        right: Box<MinimalStatement>,
        all: bool,
    },
    /// `CREATE [OR REPLACE] VIEW name AS SELECT ...`
    CreateView {
        name: ObjectName,
        or_replace: bool,
        body: String,
    },
    /// `DROP VIEW [IF EXISTS] name`
    DropView {
        name: ObjectName,
        if_exists: bool,
    },
    /// `SHOW CREATE VIEW name`
    ShowCreateView { name: ObjectName },
    Update {
        name: ObjectName,
        assignments: Vec<Assignment>,
        predicates: Vec<Predicate>,
        order_by: Vec<OrderBy>,
        limit: Option<usize>,
    },
    DeleteFrom {
        name: ObjectName,
        predicates: Vec<Predicate>,
        subquery_predicates: Vec<SubqueryPredicate>,
        order_by: Vec<OrderBy>,
        limit: Option<usize>,
    },
    Grant {
        privilege: String,
        database: Option<String>,
        table: Option<String>,
        username: String,
    },
    Revoke {
        privilege: String,
        database: Option<String>,
        table: Option<String>,
        username: String,
    },
    FlushLogs,
    FlushTables,
    FlushPrivileges,
    SetNames { charset: String },
    SetCharacterSet { charset: String },
    /// Generic SET variable: `SET [GLOBAL|SESSION|@@global.|@@session.|@@] var = value`
    SetVariable { scope: SetScope, name: String, value: String },
    /// SET autocommit = 0/1
    SetAutocommit { value: bool },
    ShowEngineStatus,
    ShowWarnings,
    ShowCollation { like: Option<String> },
    ShowCharacterSet { like: Option<String> },
    ShowFullTables {
        database: Option<String>,
        like: Option<String>,
        /// WHERE Table_type = 'VIEW' / != 'VIEW' etc.
        where_table_type: Option<(bool, String)>,
    },
    ShowFullColumns { name: ObjectName, like: Option<String> },
    SelectVersion,
    SelectDatabase,
    SelectCurrentUser,
    SelectConnectionId,
    /// SELECT @@var1, @@var2, ... with optional LIMIT
    SelectSystemVariables { vars: Vec<SystemVariableRef> },

    /// FROM-less SELECT expressions: `SELECT expr1 [AS alias1], expr2 [AS alias2], ...`
    SelectExpr {
        expressions: Vec<(Expr, Option<String>)>,
    },

    // -----------------------------------------------------------------------
    // Stored procedures and functions
    // -----------------------------------------------------------------------
    CreateProcedure {
        name: ObjectName,
        or_replace: bool,
        /// Raw parameter-list string, e.g. "IN p1 INT, IN p2 VARCHAR(255)"
        params: String,
        /// Raw body (including BEGIN...END)
        body: String,
    },
    DropProcedure { name: ObjectName, if_exists: bool },
    CallProcedure { name: ObjectName, args: Vec<String> },
    ShowProcedureStatus { like: Option<String> },
    ShowCreateProcedure { name: ObjectName },

    CreateFunction {
        name: ObjectName,
        or_replace: bool,
        params: String,
        returns: String,
        body: String,
    },
    DropFunction { name: ObjectName, if_exists: bool },
    ShowFunctionStatus { like: Option<String> },
    ShowCreateFunction { name: ObjectName },

    // -----------------------------------------------------------------------
    // Triggers
    // -----------------------------------------------------------------------
    CreateTrigger {
        name: String,
        timing: String,    // BEFORE | AFTER
        event: String,     // INSERT | UPDATE | DELETE
        table: ObjectName,
        body: String,
    },
    DropTrigger { name: String, table: Option<ObjectName>, if_exists: bool },
    ShowTriggers { database: Option<String>, like: Option<String> },
    ShowCreateTrigger { name: String },

    // -----------------------------------------------------------------------
    // Events
    // -----------------------------------------------------------------------
    CreateEvent {
        name: ObjectName,
        if_not_exists: bool,
        schedule: String,  // raw schedule expression
        body: String,
    },
    DropEvent { name: ObjectName, if_exists: bool },
    AlterEvent { name: ObjectName, enabled: bool },
    ShowEvents { database: Option<String>, like: Option<String> },

    // -----------------------------------------------------------------------
    // Misc compatibility
    // -----------------------------------------------------------------------
    /// DELIMITER command (sent by some clients/CLI tools); treated as no-op
    Delimiter { delimiter: String },

    // -----------------------------------------------------------------------
    // Replication / Binlog
    // -----------------------------------------------------------------------
    ShowMasterStatus,
    ShowBinlogEvents { limit: Option<usize> },
    ResetMaster,
    PurgeBinlogTo { position: u64 },

    // -----------------------------------------------------------------------
    // Metrics & Observability
    // -----------------------------------------------------------------------
    ShowMetrics { like: Option<String> },

    // -----------------------------------------------------------------------
    // Audit
    // -----------------------------------------------------------------------
    ShowAuditLog { limit: Option<usize> },

    Unsupported(ParsedStatement),
}
