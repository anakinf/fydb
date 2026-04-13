#[allow(unused_imports)]
use std::{
    cmp::Ordering as CmpOrdering,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, atomic::{AtomicU64, Ordering}},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[allow(unused_imports)]
use anyhow::{Context, anyhow};
#[allow(unused_imports)]
use fydb_protocol::{ColumnDefinition, OkPacket, StatusFlags, TextResultset, column_type};
#[allow(unused_imports)]
use fydb_session::{ConnectionPhase, IsolationLevel, SessionState};
#[allow(unused_imports)]
use fydb_sql::{
    AlterTableAction, Assignment, ColumnPosition, Expr, BinaryOperator, BoolOperator,
    IsolationLevelSpec, MinimalStatement, ObjectName, OrderBy,
    Predicate, PredicateOperator as SqlPredicateOperator, SelectAggregate, SelectAggregateItem,
    SelectJoin, SelectJoinType, SelectProjection, SetScope, parse_minimal,
};
#[allow(unused_imports)]
use fydb_storage::{
    AccessPath, Catalog, CatalogError, ColumnCatalog, EventCatalog, IndexCatalog, Privilege,
    ProcedureCatalog, TableCatalog, TriggerCatalog,
    PredicateOperator as StoragePredicateOperator, Row, RowPredicate, RowUpdate,
    normalize_mysql_native_password_verifier,
};
#[allow(unused_imports)]
use crate::{
    protocol_error::ProtocolError,
    redo_log::{
        Mutation, RedoRecord, append_redo_record, apply_mutation_with_transaction_id,
        load_redo_records_with_metadata, replay_records, rewrite_redo_log, truncate_redo_log,
    },
    undo_log::{UndoMutation, UndoRecord, append_undo_record, load_undo_records, truncate_undo_log},
};
#[allow(unused_imports)]
use super::schema_views::{quote_identifier, is_system_schema};
#[allow(unused_imports)]
use super::{
    ServerState, ExecutionOutcome, execute_query, SystemView, LiveSession, VisibleTransaction,
    VisibleLock, LockMode, LockRequest, ResourceLock,
    SQLSTATE_NOT_SUPPORTED, SQLSTATE_GENERAL_ERROR, SQLSTATE_UNKNOWN_DATABASE,
    SQLSTATE_NO_DATABASE, SQLSTATE_TABLE_EXISTS, SQLSTATE_TABLE_NOT_FOUND,
    SQLSTATE_GROUP_BY_ERROR, SQLSTATE_COLUMN_COUNT_MISMATCH, SQLSTATE_UNKNOWN_COLUMN,
    SQLSTATE_INTEGRITY_CONSTRAINT_VIOLATION, SQLSTATE_NUMERIC_VALUE_OUT_OF_RANGE,
    SQLSTATE_TRANSACTION_STATE, SQLSTATE_SERIALIZATION_FAILURE, SQLSTATE_INSUFFICIENT_PRIVILEGE,
    SQLSTATE_SAVEPOINT_ERROR, SQLSTATE_LOCK_WAIT_TIMEOUT, SQLSTATE_ACTIVE_SQL_TRANSACTION,
    INFORMATION_SCHEMA_NAME, PERFORMANCE_SCHEMA_NAME,
    INFORMATION_SCHEMA_TABLES_VIEW, INFORMATION_SCHEMA_SCHEMATA_VIEW,
    INFORMATION_SCHEMA_COLUMNS_VIEW, INFORMATION_SCHEMA_STATISTICS_VIEW,
    PERFORMANCE_SCHEMA_GLOBAL_STATUS_VIEW, PERFORMANCE_SCHEMA_GLOBAL_VARIABLES_VIEW,
    PERFORMANCE_SCHEMA_HEALTH_VIEW, PERFORMANCE_SCHEMA_LOCKS_VIEW,
    PERFORMANCE_SCHEMA_PROCESSLIST_VIEW, PERFORMANCE_SCHEMA_TRANSACTIONS_VIEW,
    session_status_flags,
};
#[allow(unused_imports)]
use super::helpers::*;
#[allow(unused_imports)]
use super::explain::*;
#[allow(unused_imports)]
use super::query::*;
#[allow(unused_imports)]
use super::runtime_views::*;
#[allow(unused_imports)]
use super::schema_views::*;
#[allow(unused_imports)]
use super::system_vars::*;
#[allow(unused_imports)]
use super::undo::*;
#[allow(unused_imports)]
use super::exprs::*;

pub(super) fn handle(
    state: &ServerState,
    session: &mut SessionState,
    sql: &str,
    stmt: MinimalStatement,
) -> Result<ExecutionOutcome, ProtocolError> {
    #[allow(unused_variables)]
    let _ = sql;
    match stmt {
        MinimalStatement::CreateIndex {
            name,
            table,
            columns,
            unique,
            if_not_exists,
        } => {
            validate_index_name(&name)?;
            if columns.is_empty() {
                return Err(ProtocolError::new(
                    1105,
                    SQLSTATE_GENERAL_ERROR,
                    "An index must reference at least 1 column",
                ));
            }

            let (schema, table_name) = resolve_object_name(session, &table)?;
            ensure_writable_schema(&schema)?;
            check_privilege(state, session, Privilege::Index, &schema, &table_name)?;
            let created = state.apply_catalog_change_dynamic(
                session,
                vec![Mutation::CreateIndex {
                    schema: schema.clone(),
                    table: table_name.clone(),
                    index_name: name.clone(),
                    columns: columns.clone(),
                    unique,
                }],
                |catalog, _| {
                    let already_exists = catalog
                        .get_table(&schema, &table_name)
                        .map_err(map_catalog_error)?
                        .indexes
                        .iter()
                        .any(|index| index.name.eq_ignore_ascii_case(&name));
                    if already_exists {
                        if if_not_exists {
                            return Ok((false, Vec::new()));
                        }
                        return Err(map_catalog_error(CatalogError::IndexExists(name.clone())));
                    }
                    catalog
                        .create_index(&schema, &table_name, &name, columns.clone(), unique)
                        .map_err(map_catalog_error)?;
                    Ok((
                        true,
                        vec![Mutation::CreateIndex {
                            schema: schema.clone(),
                            table: table_name.clone(),
                            index_name: name.clone(),
                            columns: columns.clone(),
                            unique,
                        }],
                    ))
                },
            )?;

            let mut ok = OkPacket::new(format!(
                "index '{}.{}.{}' {}",
                schema,
                table_name,
                name,
                if created { "created" } else { "already exists" }
            ));
            ok.affected_rows = if created { 1 } else { 0 };
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::DropIndex {
            name,
            table,
            if_exists,
        } => {
            validate_index_name(&name)?;
            let (schema, table_name) = resolve_object_name(session, &table)?;
            ensure_writable_schema(&schema)?;
            check_privilege(state, session, Privilege::Index, &schema, &table_name)?;
            let dropped = state.apply_catalog_change_dynamic(
                session,
                vec![Mutation::DropIndex {
                    schema: schema.clone(),
                    table: table_name.clone(),
                    index_name: name.clone(),
                }],
                |catalog, _| {
                    let exists = catalog
                        .get_table(&schema, &table_name)
                        .map_err(map_catalog_error)?
                        .indexes
                        .iter()
                        .any(|index| index.name.eq_ignore_ascii_case(&name));
                    if !exists {
                        if if_exists {
                            return Ok((false, Vec::new()));
                        }
                        return Err(map_catalog_error(CatalogError::IndexNotFound(name.clone())));
                    }
                    catalog
                        .drop_index(&schema, &table_name, &name)
                        .map_err(map_catalog_error)?;
                    Ok((
                        true,
                        vec![Mutation::DropIndex {
                            schema: schema.clone(),
                            table: table_name.clone(),
                            index_name: name.clone(),
                        }],
                    ))
                },
            )?;

            let mut ok = OkPacket::new(format!(
                "index '{}.{}.{}' {}",
                schema,
                table_name,
                name,
                if dropped { "dropped" } else { "not found" }
            ));
            ok.affected_rows = if dropped { 1 } else { 0 };
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::CreateDatabase {
            name,
            if_not_exists,
        } => {
            if name.is_empty() {
                return Err(ProtocolError::new(
                    1102,
                    SQLSTATE_GENERAL_ERROR,
                    "Incorrect database name ''",
                ));
            }
            check_privilege(state, session, Privilege::Create, &name, "*")?;

            state.apply_catalog_change(
                session,
                vec![Mutation::CreateDatabase { name: name.clone() }],
                |catalog, _| {
                    if !catalog.create_database(&name) && !if_not_exists {
                        return Err(ProtocolError::new(
                            1007,
                            SQLSTATE_GENERAL_ERROR,
                            format!("Can't create database '{}'; database exists", name),
                        ));
                    }
                    Ok(())
                },
            )?;

            let mut ok = OkPacket::new(if if_not_exists {
                format!("database '{}' ensured", name)
            } else {
                format!("database '{}' created", name)
            });
            ok.affected_rows = 1;
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::DropDatabase { name, if_exists } => {
            check_privilege(state, session, Privilege::Drop, &name, "*")?;
            let existed = state.read_catalog(session, |catalog| Ok(catalog.database_exists(&name)))?;
            if existed {
                state.apply_catalog_change(
                    session,
                    vec![Mutation::DropDatabase { name: name.clone() }],
                    |catalog, _| catalog.drop_database(&name).map_err(map_catalog_error),
                )?;
            } else if !if_exists {
                return Err(map_catalog_error(CatalogError::DatabaseNotFound(name)));
            }
            let mut ok = OkPacket::new(format!("database '{}' dropped", name));
            ok.affected_rows = if existed { 1 } else { 0 };
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::CreateUser {
            username,
            password,
            superuser,
            if_not_exists,
        } => {
            validate_username(&username)?;
            require_superuser(state, session)?;
            // Validate password against the password policy.
            if let Err(reason) = state.password_policy.validate(&password) {
                return Err(ProtocolError::new(
                    1819,
                    SQLSTATE_GENERAL_ERROR,
                    format!("password does not meet policy requirements: {}", reason),
                ));
            }
            let password_verifier = normalize_mysql_native_password_verifier(&password);
            let created = state.apply_catalog_change_dynamic(
                session,
                vec![Mutation::CreateUser {
                    username: username.clone(),
                    password_verifier: password_verifier.clone(),
                    superuser,
                }],
                |catalog, _| {
                    if catalog.user_exists(&username) {
                        if if_not_exists {
                            return Ok((false, Vec::new()));
                        }
                        return Err(map_catalog_error(CatalogError::UserExists(username.clone())));
                    }
                    catalog
                        .create_user(&username, &password, superuser)
                        .map_err(map_catalog_error)?;
                    Ok((
                        true,
                        vec![Mutation::CreateUser {
                            username: username.clone(),
                            password_verifier: password_verifier.clone(),
                            superuser,
                        }],
                    ))
                },
            )?;

            let mut ok = OkPacket::new(format!(
                "user '{}' {}",
                username,
                if created { "created" } else { "already exists" }
            ));
            ok.affected_rows = if created { 1 } else { 0 };
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::AlterUser {
            username,
            password,
            if_exists,
        } => {
            validate_username(&username)?;
            require_user_admin_or_self(state, session, &username)?;
            // Validate password against the password policy.
            if let Err(reason) = state.password_policy.validate(&password) {
                return Err(ProtocolError::new(
                    1819,
                    SQLSTATE_GENERAL_ERROR,
                    format!("password does not meet policy requirements: {}", reason),
                ));
            }
            let password_verifier = normalize_mysql_native_password_verifier(&password);
            let altered = state.apply_catalog_change_dynamic(
                session,
                vec![Mutation::AlterUser {
                    username: username.clone(),
                    password_verifier: password_verifier.clone(),
                }],
                |catalog, _| {
                    if !catalog.user_exists(&username) {
                        if if_exists {
                            return Ok((false, Vec::new()));
                        }
                        return Err(map_catalog_error(CatalogError::UserNotFound(username.clone())));
                    }
                    catalog
                        .alter_user_password(&username, &password)
                        .map_err(map_catalog_error)?;
                    Ok((
                        true,
                        vec![Mutation::AlterUser {
                            username: username.clone(),
                            password_verifier: password_verifier.clone(),
                        }],
                    ))
                },
            )?;

            let mut ok = OkPacket::new(format!(
                "user '{}' {}",
                username,
                if altered { "altered" } else { "not found" }
            ));
            ok.affected_rows = if altered { 1 } else { 0 };
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::RenameTable { name, new_name } => {
            let (schema, table) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            let (new_schema, new_table) = resolve_object_name(session, &new_name)?;
            ensure_writable_schema(&new_schema)?;
            state.apply_catalog_change(
                session,
                vec![Mutation::RenameTable {
                    schema: schema.clone(),
                    table: table.clone(),
                    new_schema: new_schema.clone(),
                    new_table: new_table.clone(),
                }],
                |catalog, _| {
                    catalog
                        .rename_table(&schema, &table, &new_schema, &new_table)
                        .map_err(map_catalog_error)
                },
            )?;

            let mut ok = OkPacket::new(format!(
                "table '{}.{}' renamed to '{}.{}'",
                schema, table, new_schema, new_table
            ));
            ok.affected_rows = 1;
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::AlterTable { name, action } => {
            let (schema, table) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            check_privilege(state, session, Privilege::Alter, &schema, &table)?;
            match action {
                AlterTableAction::AddColumn {
                    column,
                    default_value,
                    position,
                } => {
                    let default_value = default_value.or(column.default_value.clone());
                    let col_name = column.name.clone();
                    let column = ColumnCatalog {
                        name: column.name,
                        data_type: column.data_type,
                        nullable: column.nullable,
                        default_value: default_value.clone(),
                        auto_increment: column.auto_increment,
                    };
                    state.apply_catalog_change(
                        session,
                        vec![Mutation::AlterTableAddColumn {
                            schema: schema.clone(),
                            table: table.clone(),
                            column: column.clone(),
                            default_value: default_value.clone(),
                        }],
                        |catalog, _| {
                            catalog
                                .add_column(&schema, &table, column, default_value)
                                .map_err(map_catalog_error)?;
                            if let Some(ref pos) = position {
                                let (first, after) = match pos {
                                    ColumnPosition::First => (true, None),
                                    ColumnPosition::After(col) => (false, Some(col.as_str())),
                                };
                                catalog
                                    .reorder_column(&schema, &table, &col_name, first, after)
                                    .map_err(map_catalog_error)?;
                            }
                            Ok(())
                        },
                    )?;

                    let mut ok = OkPacket::new(format!(
                        "table '{}.{}' altered: column added",
                        schema, table
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::ModifyColumn { column, position } => {
                    let column_catalog = ColumnCatalog {
                        name: column.name.clone(),
                        data_type: column.data_type.clone(),
                        nullable: column.nullable,
                        default_value: column.default_value.clone(),
                        auto_increment: column.auto_increment,
                    };
                    let old_name = column.name.clone();
                    let col_name = column.name.clone();
                    state.apply_catalog_change(
                        session,
                        vec![Mutation::AlterTableModifyColumn {
                            schema: schema.clone(),
                            table: table.clone(),
                            old_name: old_name.clone(),
                            column: column_catalog.clone(),
                        }],
                        |catalog, _| {
                            catalog
                                .modify_column(&schema, &table, &old_name, column_catalog)
                                .map_err(map_catalog_error)?;
                            if let Some(ref pos) = position {
                                let (first, after) = match pos {
                                    ColumnPosition::First => (true, None),
                                    ColumnPosition::After(col) => (false, Some(col.as_str())),
                                };
                                catalog
                                    .reorder_column(&schema, &table, &col_name, first, after)
                                    .map_err(map_catalog_error)?;
                            }
                            Ok(())
                        },
                    )?;

                    let mut ok = OkPacket::new(format!(
                        "table '{}.{}' altered: column '{}' modified",
                        schema, table, old_name
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::ChangeColumn { old_name, column, position } => {
                    let col_name = column.name.clone();
                    let column_catalog = ColumnCatalog {
                        name: column.name.clone(),
                        data_type: column.data_type.clone(),
                        nullable: column.nullable,
                        default_value: column.default_value.clone(),
                        auto_increment: column.auto_increment,
                    };
                    state.apply_catalog_change(
                        session,
                        vec![Mutation::AlterTableModifyColumn {
                            schema: schema.clone(),
                            table: table.clone(),
                            old_name: old_name.clone(),
                            column: column_catalog.clone(),
                        }],
                        |catalog, _| {
                            catalog
                                .modify_column(&schema, &table, &old_name, column_catalog)
                                .map_err(map_catalog_error)?;
                            if let Some(ref pos) = position {
                                let (first, after) = match pos {
                                    ColumnPosition::First => (true, None),
                                    ColumnPosition::After(col) => (false, Some(col.as_str())),
                                };
                                catalog
                                    .reorder_column(&schema, &table, &col_name, first, after)
                                    .map_err(map_catalog_error)?;
                            }
                            Ok(())
                        },
                    )?;

                    let mut ok = OkPacket::new(format!(
                        "table '{}.{}' altered: column '{}' changed to '{}'",
                        schema, table, old_name, column.name
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::AddPrimaryKey { columns } => {
                    validate_primary_key_columns(state, session, &schema, &table, &columns)?;
                    state.apply_catalog_change(
                        session,
                        vec![Mutation::CreateIndex {
                            schema: schema.clone(),
                            table: table.clone(),
                            index_name: "PRIMARY".to_string(),
                            columns: columns.clone(),
                            unique: true,
                        }],
                        |catalog, _| {
                            catalog
                                .create_index(&schema, &table, "PRIMARY", columns.clone(), true)
                                .map_err(map_catalog_error)
                        },
                    )?;

                    let mut ok = OkPacket::new(format!(
                        "table '{}.{}' altered: primary key added",
                        schema, table
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::AddIndex {
                    name,
                    columns,
                    unique,
                } => {
                    validate_index_name(&name)?;
                    if columns.is_empty() {
                        return Err(ProtocolError::new(
                            1105,
                            SQLSTATE_GENERAL_ERROR,
                            "An index must reference at least 1 column",
                        ));
                    }

                    state.apply_catalog_change(
                        session,
                        vec![Mutation::CreateIndex {
                            schema: schema.clone(),
                            table: table.clone(),
                            index_name: name.clone(),
                            columns: columns.clone(),
                            unique,
                        }],
                        |catalog, _| {
                            catalog
                                .create_index(&schema, &table, &name, columns.clone(), unique)
                                .map_err(map_catalog_error)
                        },
                    )?;

                    let mut ok = OkPacket::new(format!(
                        "index '{}.{}.{}' created",
                        schema, table, name
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::DropPrimaryKey => {
                    state.apply_catalog_change(
                        session,
                        vec![Mutation::DropIndex {
                            schema: schema.clone(),
                            table: table.clone(),
                            index_name: "PRIMARY".to_string(),
                        }],
                        |catalog, _| {
                            catalog
                                .drop_index(&schema, &table, "PRIMARY")
                                .map_err(map_catalog_error)
                        },
                    )?;

                    let mut ok = OkPacket::new(format!(
                        "table '{}.{}' altered: primary key dropped",
                        schema, table
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::DropIndex { name } => {
                    validate_index_name(&name)?;
                    state.apply_catalog_change(
                        session,
                        vec![Mutation::DropIndex {
                            schema: schema.clone(),
                            table: table.clone(),
                            index_name: name.clone(),
                        }],
                        |catalog, _| {
                            catalog
                                .drop_index(&schema, &table, &name)
                                .map_err(map_catalog_error)
                        },
                    )?;

                    let mut ok = OkPacket::new(format!(
                        "index '{}.{}.{}' dropped",
                        schema, table, name
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::SetColumnDefault {
                    column_name,
                    default_value,
                } => {
                    state.apply_catalog_change(
                        session,
                        vec![Mutation::AlterTableSetColumnDefault {
                            schema: schema.clone(),
                            table: table.clone(),
                            column_name: column_name.clone(),
                            default_value: Some(default_value.clone()),
                        }],
                        |catalog, _| {
                            catalog
                                .set_column_default(
                                    &schema,
                                    &table,
                                    &column_name,
                                    Some(default_value.clone()),
                                )
                                .map_err(map_catalog_error)
                        },
                    )?;

                    let mut ok = OkPacket::new(format!(
                        "table '{}.{}' altered: column '{}' default set",
                        schema, table, column_name
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::DropColumnDefault { column_name } => {
                    state.apply_catalog_change(
                        session,
                        vec![Mutation::AlterTableSetColumnDefault {
                            schema: schema.clone(),
                            table: table.clone(),
                            column_name: column_name.clone(),
                            default_value: None,
                        }],
                        |catalog, _| {
                            catalog
                                .set_column_default(&schema, &table, &column_name, None)
                                .map_err(map_catalog_error)
                        },
                    )?;

                    let mut ok = OkPacket::new(format!(
                        "table '{}.{}' altered: column '{}' default dropped",
                        schema, table, column_name
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::DropColumn { column_name } => {
                    state.apply_catalog_change(
                        session,
                        vec![Mutation::AlterTableDropColumn {
                            schema: schema.clone(),
                            table: table.clone(),
                            column_name: column_name.clone(),
                        }],
                        |catalog, _| {
                            catalog
                                .drop_column(&schema, &table, &column_name)
                                .map_err(map_catalog_error)
                        },
                    )?;

                    let mut ok = OkPacket::new(format!(
                        "table '{}.{}' altered: column dropped",
                        schema, table
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::RenameColumn { old_name, new_name } => {
                    state.apply_catalog_change(
                        session,
                        vec![Mutation::AlterTableRenameColumn {
                            schema: schema.clone(),
                            table: table.clone(),
                            old_name: old_name.clone(),
                            new_name: new_name.clone(),
                        }],
                        |catalog, _| {
                            catalog
                                .rename_column(&schema, &table, &old_name, &new_name)
                                .map_err(map_catalog_error)
                        },
                    )?;

                    let mut ok = OkPacket::new(format!(
                        "table '{}.{}' altered: column '{}' renamed to '{}'",
                        schema, table, old_name, new_name
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::RenameTo { new_name } => {
                    let (new_schema, new_table) = resolve_object_name(session, &new_name)?;
                    ensure_writable_schema(&new_schema)?;
                    state.apply_catalog_change(
                        session,
                        vec![Mutation::RenameTable {
                            schema: schema.clone(),
                            table: table.clone(),
                            new_schema: new_schema.clone(),
                            new_table: new_table.clone(),
                        }],
                        |catalog, _| {
                            catalog
                                .rename_table(&schema, &table, &new_schema, &new_table)
                                .map_err(map_catalog_error)
                        },
                    )?;

                    let mut ok = OkPacket::new(format!(
                        "table '{}.{}' renamed to '{}.{}'",
                        schema, table, new_schema, new_table
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::Comment { comment } => {
                    let comment_val = comment.clone();
                    state.apply_catalog_change(
                        session,
                        vec![Mutation::AlterTableComment {
                            schema: schema.clone(),
                            table: table.clone(),
                            comment: comment.clone(),
                        }],
                        |catalog, _| {
                            catalog
                                .set_table_comment(&schema, &table, &comment_val)
                                .map_err(map_catalog_error)
                        },
                    )?;
                    let mut ok = OkPacket::new(format!(
                        "table '{}.{}' comment set",
                        schema, table
                    ));
                    ok.affected_rows = 1;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
                AlterTableAction::TableOptions { comment } => {
                    if let Some(ref c) = comment {
                        let c = c.clone();
                        state.apply_catalog_change(
                            session,
                            vec![Mutation::AlterTableComment {
                                schema: schema.clone(),
                                table: table.clone(),
                                comment: c.clone(),
                            }],
                            |catalog, _| {
                                catalog
                                    .set_table_comment(&schema, &table, &c)
                                    .map_err(map_catalog_error)
                            },
                        )?;
                    }
                    let mut ok = OkPacket::new(format!(
                        "table '{}.{}' options set",
                        schema, table
                    ));
                    ok.affected_rows = 0;
                    ok.status_flags = session_status_flags(session);
                    Ok(ExecutionOutcome::Ok(ok))
                }
            }
        }

        MinimalStatement::DropUser { username, if_exists } => {
            validate_username(&username)?;
            let current_user = require_superuser(state, session)?;
            let target = state.read_catalog(session, |catalog| {
                if if_exists && !catalog.user_exists(&username) {
                    return Ok(None);
                }
                let target = catalog.get_user(&username).map_err(map_catalog_error)?;
                if target.username.eq_ignore_ascii_case(&current_user) {
                    return Err(ProtocolError::new(
                        1105,
                        SQLSTATE_GENERAL_ERROR,
                        format!(
                            "Cannot drop currently authenticated user '{}'",
                            target.username
                        ),
                    ));
                }
                if target.superuser && catalog.superuser_count() <= 1 {
                    return Err(ProtocolError::new(
                        1105,
                        SQLSTATE_GENERAL_ERROR,
                        "Cannot drop the last superuser account",
                    ));
                }
                Ok(Some(target))
            })?;
            if target.is_none() {
                let mut ok = OkPacket::new(format!("user '{}' not found", username));
                ok.affected_rows = 0;
                ok.status_flags = session_status_flags(session);
                return Ok(ExecutionOutcome::Ok(ok));
            }

            state.apply_catalog_change(
                session,
                vec![Mutation::DropUser {
                    username: username.clone(),
                }],
                |catalog, _| catalog.drop_user(&username).map_err(map_catalog_error),
            )?;

            let mut ok = OkPacket::new(format!("user '{}' dropped", username));
            ok.affected_rows = 1;
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::CreateTable {
            name,
            if_not_exists,
            columns,
            primary_key_columns,
            indexes,
            partition,
        } => {
            if columns.is_empty() {
                return Err(ProtocolError::new(
                    1113,
                    SQLSTATE_GENERAL_ERROR,
                    "A table must have at least 1 column",
                ));
            }

            let (schema, table) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            check_privilege(state, session, Privilege::Create, &schema, &table)?;
            let inline_primary_key_columns = columns
                .iter()
                .filter(|column| column.primary_key)
                .map(|column| column.name.clone())
                .collect::<Vec<_>>();
            if inline_primary_key_columns.len() > 1
                || (!inline_primary_key_columns.is_empty() && !primary_key_columns.is_empty())
            {
                return Err(ProtocolError::new(
                    1068,
                    SQLSTATE_GENERAL_ERROR,
                    "Multiple primary key defined",
                ));
            }
            let primary_key_columns = if primary_key_columns.is_empty() {
                inline_primary_key_columns
            } else {
                primary_key_columns
            };
            let mut seen_columns = std::collections::BTreeSet::new();
            for column in &columns {
                let normalized = column.name.to_ascii_lowercase();
                if !seen_columns.insert(normalized) {
                    return Err(ProtocolError::new(
                        1060,
                        SQLSTATE_GENERAL_ERROR,
                        format!("Duplicate column name '{}'", column.name),
                    ));
                }
            }
            for index in &indexes {
                validate_index_name(&index.name)?;
            }
            // Capture inline UNIQUE columns before consuming the ColumnSpec list
            let inline_unique_columns: Vec<String> = columns
                .iter()
                .filter(|col| col.unique && !col.primary_key)
                .map(|col| col.name.clone())
                .collect();
            let mut columns: Vec<ColumnCatalog> = columns
                .into_iter()
                .map(|column| ColumnCatalog {
                    name: column.name,
                    data_type: column.data_type,
                    nullable: column.nullable,
                    default_value: column.default_value,
                    auto_increment: column.auto_increment,
                })
                .collect();
            if !primary_key_columns.is_empty() {
                for primary_key_column in &primary_key_columns {
                    let Some(column) = columns
                        .iter_mut()
                        .find(|column| column.name.eq_ignore_ascii_case(primary_key_column))
                    else {
                        return Err(ProtocolError::new(
                            1072,
                            SQLSTATE_GENERAL_ERROR,
                            format!("Key column '{}' doesn't exist in table", primary_key_column),
                        ));
                    };
                    column.nullable = false;
                }
            }
            let mut mutations = vec![Mutation::CreateTable {
                schema: schema.clone(),
                table: table.clone(),
                columns: columns.clone(),
            }];
            if !primary_key_columns.is_empty() {
                mutations.push(Mutation::CreateIndex {
                    schema: schema.clone(),
                    table: table.clone(),
                    index_name: "PRIMARY".to_string(),
                    columns: primary_key_columns.clone(),
                    unique: true,
                });
            }
            for index in &indexes {
                mutations.push(Mutation::CreateIndex {
                    schema: schema.clone(),
                    table: table.clone(),
                    index_name: index.name.clone(),
                    columns: index.columns.clone(),
                    unique: index.unique,
                });
            }
            // Create UNIQUE indexes for inline column-level UNIQUE constraints
            for col_name in &inline_unique_columns {
                let idx_name = format!("idx_{}", col_name);
                mutations.push(Mutation::CreateIndex {
                    schema: schema.clone(),
                    table: table.clone(),
                    index_name: idx_name,
                    columns: vec![col_name.clone()],
                    unique: true,
                });
            }

            let existed = state.read_catalog(session, |catalog| {
                catalog.table_exists(&schema, &table).map_err(map_catalog_error)
            })?;
            if existed && if_not_exists {
                let mut ok = OkPacket::new(format!("table '{}.{}' ensured", schema, table));
                ok.affected_rows = 0;
                ok.status_flags = session_status_flags(session);
                return Ok(ExecutionOutcome::Ok(ok));
            }

            state.apply_catalog_change(
                session,
                mutations,
                |catalog, _| {
                    catalog
                        .create_table(&schema, &table, columns.clone())
                        .map_err(map_catalog_error)?;
                    if !primary_key_columns.is_empty() {
                        catalog
                            .create_index(
                                &schema,
                                &table,
                                "PRIMARY",
                                primary_key_columns.clone(),
                                true,
                            )
                            .map_err(map_catalog_error)?;
                    }
                    for index in &indexes {
                        catalog
                            .create_index(
                                &schema,
                                &table,
                                &index.name,
                                index.columns.clone(),
                                index.unique,
                            )
                            .map_err(map_catalog_error)?;
                    }
                    // Create UNIQUE indexes for inline column-level UNIQUE constraints
                    for col_name in &inline_unique_columns {
                        let idx_name = format!("idx_{}", col_name);
                        catalog
                            .create_index(
                                &schema,
                                &table,
                                &idx_name,
                                vec![col_name.clone()],
                                true,
                            )
                            .map_err(map_catalog_error)?;
                    }
                    // Apply partition spec if present
                    if let Some(ref part) = partition {
                        use fydb_sql::PartitionByMethod;
                        use fydb_storage::partition::{PartitionSpec, PartitionDef, PartitionMethod};
                        let spec = PartitionSpec {
                            method: match part.method {
                                PartitionByMethod::Range => PartitionMethod::Range,
                                PartitionByMethod::List => PartitionMethod::List,
                            },
                            column: part.column.clone(),
                            partitions: part.partitions.iter().map(|p| PartitionDef {
                                name: p.name.clone(),
                                boundary: p.boundary.clone(),
                            }).collect(),
                        };
                        catalog.set_partition_spec(&schema, &table, spec)
                            .map_err(map_catalog_error)?;
                    }
                    Ok(())
                },
            )?;

            let mut ok = OkPacket::new(format!("table '{}.{}' created", schema, table));
            ok.affected_rows = 1;
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::CreateTableLike {
            name,
            if_not_exists,
            source,
        } => {
            let (schema, table) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            let (source_schema, source_table) = resolve_object_name(session, &source)?;
            let source_definition = state.read_catalog(session, |catalog| {
                catalog
                    .get_table(&source_schema, &source_table)
                    .map_err(map_catalog_error)
            })?;
            let existed = state.read_catalog(session, |catalog| {
                catalog.table_exists(&schema, &table).map_err(map_catalog_error)
            })?;
            if existed && if_not_exists {
                let mut ok = OkPacket::new(format!("table '{}.{}' ensured", schema, table));
                ok.affected_rows = 0;
                ok.status_flags = session_status_flags(session);
                return Ok(ExecutionOutcome::Ok(ok));
            }

            let mut mutations = vec![Mutation::CreateTable {
                schema: schema.clone(),
                table: table.clone(),
                columns: source_definition.columns.clone(),
            }];
            for index in &source_definition.indexes {
                mutations.push(Mutation::CreateIndex {
                    schema: schema.clone(),
                    table: table.clone(),
                    index_name: index.name.clone(),
                    columns: index.columns.clone(),
                    unique: index.unique,
                });
            }

            state.apply_catalog_change(session, mutations, |catalog, _| {
                catalog
                    .create_table(&schema, &table, source_definition.columns.clone())
                    .map_err(map_catalog_error)?;
                for index in &source_definition.indexes {
                    catalog
                        .create_index(
                            &schema,
                            &table,
                            &index.name,
                            index.columns.clone(),
                            index.unique,
                        )
                        .map_err(map_catalog_error)?;
                }
                Ok(())
            })?;

            let mut ok = OkPacket::new(format!(
                "table '{}.{}' created like '{}.{}'",
                schema, table, source_schema, source_table
            ));
            ok.affected_rows = 1;
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::DropTable { name, if_exists } => {
            let (schema, table) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            check_privilege(state, session, Privilege::Drop, &schema, &table)?;
            let existed = state.read_catalog(session, |catalog| {
                catalog.table_exists(&schema, &table).map_err(map_catalog_error)
            })?;
            if existed {
                state.apply_catalog_change(
                    session,
                    vec![Mutation::DropTable {
                        schema: schema.clone(),
                        table: table.clone(),
                    }],
                    |catalog, _| catalog.drop_table(&schema, &table).map_err(map_catalog_error),
                )?;
            } else {
                // 表不存在时检查是否为视图，若是则作为 DROP VIEW 处理
                let is_view = state.read_catalog(session, |catalog| {
                    Ok::<bool, ProtocolError>(catalog.get_view(&schema, &table).is_some())
                })?;
                if is_view {
                    state.apply_catalog_change_dynamic(
                        session,
                        vec![],
                        |catalog, _txn_id| {
                            catalog.drop_view(&schema, &table, false).map_err(map_catalog_error)?;
                            Ok((0_u64, vec![]))
                        },
                    )?;
                } else if !if_exists {
                    return Err(map_catalog_error(CatalogError::TableNotFound(table)));
                }
            }
            let mut ok = OkPacket::new(format!("table '{}.{}' dropped", schema, table));
            ok.affected_rows = 1;
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::TruncateTable { name } => {
            let (schema, table) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            check_privilege(state, session, Privilege::Drop, &schema, &table)?;
            state.apply_catalog_change(
                session,
                vec![Mutation::TruncateTable {
                    schema: schema.clone(),
                    table: table.clone(),
                }],
                |catalog, _| {
                    catalog
                        .truncate_table(&schema, &table)
                        .map_err(map_catalog_error)
                },
            )?;

            let mut ok = OkPacket::new(format!("table '{}.{}' truncated", schema, table));
            ok.affected_rows = 0;
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::CreateView { name, or_replace, body } => {
            let (schema, view_name) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            check_privilege(state, session, Privilege::Create, &schema, &view_name)?;
            state.apply_catalog_change_dynamic(
                session,
                vec![],
                |catalog, _txn_id| {
                    catalog.create_view(&schema, &view_name, body.clone(), or_replace)
                        .map_err(map_catalog_error)?;
                    Ok((0_u64, vec![]))
                },
            )?;
            let mut ok = OkPacket::new(format!("View '{}.{}' created", schema, view_name));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::DropView { name, if_exists } => {
            let (schema, view_name) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            state.apply_catalog_change_dynamic(
                session,
                vec![],
                |catalog, _txn_id| {
                    catalog.drop_view(&schema, &view_name, if_exists)
                        .map_err(map_catalog_error)?;
                    Ok((0_u64, vec![]))
                },
            )?;
            let mut ok = OkPacket::new(format!("View '{}.{}' dropped", schema, view_name));
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        stmt => unreachable!("Unexpected statement in ddl handler: {:?}", stmt),
    }
}
