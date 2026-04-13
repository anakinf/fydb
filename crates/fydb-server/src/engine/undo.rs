#[allow(unused_imports)]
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
#[allow(unused_imports)]
use anyhow::{Context, anyhow};
#[allow(unused_imports)]
use fydb_protocol::{ColumnDefinition, OkPacket, StatusFlags, TextResultset, column_type};
#[allow(unused_imports)]
use fydb_session::{ConnectionPhase, IsolationLevel, SessionState};
#[allow(unused_imports)]
use fydb_sql::{
    AlterTableAction, Assignment, IsolationLevelSpec, MinimalStatement, ObjectName, OrderBy,
    Predicate, PredicateOperator as SqlPredicateOperator, SelectAggregate, SelectAggregateItem,
    SelectJoin, SelectJoinType, SelectProjection, SetScope, parse_minimal,
};
#[allow(unused_imports)]
use fydb_storage::{
    AccessPath, Catalog, CatalogError, ColumnCatalog, IndexCatalog, Privilege, TableCatalog,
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
use super::{
    ServerState, ExecutionOutcome, SystemView, LiveSession, VisibleTransaction, VisibleLock,
    LockMode, LockRequest, ResourceLock,
    SQLSTATE_NOT_SUPPORTED, SQLSTATE_GENERAL_ERROR, SQLSTATE_UNKNOWN_DATABASE,
    SQLSTATE_NO_DATABASE, SQLSTATE_TABLE_EXISTS, SQLSTATE_TABLE_NOT_FOUND,
    SQLSTATE_GROUP_BY_ERROR, SQLSTATE_COLUMN_COUNT_MISMATCH, SQLSTATE_UNKNOWN_COLUMN,
    SQLSTATE_INTEGRITY_CONSTRAINT_VIOLATION, SQLSTATE_NUMERIC_VALUE_OUT_OF_RANGE,
    SQLSTATE_TRANSACTION_STATE, SQLSTATE_SERIALIZATION_FAILURE, SQLSTATE_INSUFFICIENT_PRIVILEGE,
    SQLSTATE_SAVEPOINT_ERROR, SQLSTATE_LOCK_WAIT_TIMEOUT, 
    SQLSTATE_ACTIVE_SQL_TRANSACTION,
    INFORMATION_SCHEMA_NAME, PERFORMANCE_SCHEMA_NAME,
    INFORMATION_SCHEMA_TABLES_VIEW, INFORMATION_SCHEMA_SCHEMATA_VIEW,
    INFORMATION_SCHEMA_COLUMNS_VIEW, INFORMATION_SCHEMA_STATISTICS_VIEW,
    PERFORMANCE_SCHEMA_GLOBAL_STATUS_VIEW, PERFORMANCE_SCHEMA_GLOBAL_VARIABLES_VIEW,
    PERFORMANCE_SCHEMA_HEALTH_VIEW, PERFORMANCE_SCHEMA_LOCKS_VIEW,
    PERFORMANCE_SCHEMA_PROCESSLIST_VIEW, PERFORMANCE_SCHEMA_TRANSACTIONS_VIEW,
    session_status_flags,
};
use super::helpers::map_catalog_error;

pub fn replay_undo_records(catalog: &mut Catalog, records: &[UndoRecord]) {
    for record in records.iter().rev() {
        for mutation in &record.mutations {
            let _ = apply_undo_mutation(catalog, mutation);
        }
    }
}

#[allow(dead_code)] // Used during crash recovery (not yet activated)
pub fn apply_undo_mutation(catalog: &mut Catalog, mutation: &UndoMutation) -> Result<(), String> {
    match mutation {
        UndoMutation::DeleteInsertedRow { schema, table, row_id } => {
            catalog.delete_row_by_id(schema, table, *row_id).map_err(|e| e.to_string())
        }
        UndoMutation::RestoreDeletedRow { schema, table, row } => {
            let mut restored = row.clone();
            restored.deleted_transaction_id = None;
            catalog.push_raw_row(schema, table, restored).map_err(|e| e.to_string())
        }
        UndoMutation::RestoreUpdatedRow { schema, table, before, after_row_id } => {
            catalog.delete_row_by_id(schema, table, *after_row_id).map_err(|e| e.to_string())?;
            let mut restored = before.clone();
            restored.deleted_transaction_id = None;
            catalog.push_raw_row(schema, table, restored).map_err(|e| e.to_string())
        }
        UndoMutation::DropCreatedDatabase { name } => {
            catalog.drop_database(name).map_err(|e| e.to_string())
        }
        UndoMutation::RestoreDroppedDatabase { name, tables } => {
            catalog.create_database(name);
            for (tname, tc) in tables {
                let _ = catalog.restore_table(name, tname, tc.clone());
            }
            Ok(())
        }
        UndoMutation::DropCreatedTable { schema, table } => {
            catalog.drop_table(schema, table).map_err(|e| e.to_string())
        }
        UndoMutation::RestoreDroppedTable { schema, table, table_catalog } => {
            catalog.restore_table(schema, table, table_catalog.clone()).map_err(|e| e.to_string())
        }
        UndoMutation::RestoreTruncatedRows { schema, table, rows } => {
            catalog.replace_rows(schema, table, rows.clone()).map_err(|e| e.to_string())
        }
        UndoMutation::UndoAddColumn { schema, table, column_name } => {
            catalog.drop_column(schema, table, column_name).map_err(|e| e.to_string())
        }
        UndoMutation::UndoDropColumn { schema, table, column, ordinal, values } => {
            catalog.restore_column(schema, table, column.clone(), *ordinal, values).map_err(|e| e.to_string())
        }
        UndoMutation::UndoModifyColumn { schema, table, old_name, old_column } => {
            catalog.restore_modified_column(schema, table, old_name, old_column.clone()).map_err(|e| e.to_string())
        }
        UndoMutation::UndoRenameColumn { schema, table, old_name, new_name } => {
            catalog.rename_column(schema, table, new_name, old_name).map_err(|e| e.to_string())
        }
        UndoMutation::UndoSetColumnDefault { schema, table, column_name, old_default } => {
            catalog.set_column_default(schema, table, column_name, old_default.clone()).map_err(|e| e.to_string())
        }
        UndoMutation::UndoRenameTable { schema, table, old_schema, old_table } => {
            catalog.rename_table(schema, table, old_schema, old_table).map_err(|e| e.to_string())
        }
        UndoMutation::UndoCreateIndex { schema, table, index_name } => {
            catalog.drop_index(schema, table, index_name).map_err(|e| e.to_string())
        }
        UndoMutation::UndoDropIndex { schema, table, index } => {
            catalog.restore_index(schema, table, index.clone()).map_err(|e| e.to_string())
        }
        UndoMutation::DropCreatedUser { username } => {
            catalog.drop_user(username).map_err(|e| e.to_string())
        }
        UndoMutation::RestoreDroppedUser {
            username,
            password_verifier,
            superuser,
        } => {
            catalog
                .create_user_with_verifier(username, password_verifier, *superuser)
                .map_err(|e| e.to_string())
        }
        UndoMutation::UndoAlterUser {
            username,
            old_password_verifier,
        } => {
            catalog
                .alter_user_password_verifier(username, old_password_verifier)
                .map_err(|e| e.to_string())
        }
        UndoMutation::UndoGrantPrivilege { username, privilege, database, table } => {
            catalog.revoke_privilege(username, *privilege, database.clone(), table.clone()).map_err(|e| e.to_string())
        }
        UndoMutation::UndoRevokePrivilege { username, privilege, database, table } => {
            catalog.grant_privilege(username, *privilege, database.clone(), table.clone()).map_err(|e| e.to_string())
        }
    }
}

pub fn build_undo_record(
    transaction_id: u64,
    base_catalog: &Catalog,
    mutations: &[Mutation],
) -> Result<Option<UndoRecord>, ProtocolError> {
    let mut working_catalog = base_catalog.clone();
    let mut undo_mutations = Vec::new();

    for mutation in mutations {
        match mutation {
            Mutation::InsertRow {
                schema,
                table,
                values,
            } => {
                let before_table = working_catalog
                    .get_table(schema, table)
                    .map_err(map_catalog_error)?;
                let before_row_ids = before_table
                    .rows
                    .iter()
                    .map(|row| row.row_id)
                    .collect::<BTreeSet<_>>();
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|error| {
                        ProtocolError::new(
                            1105,
                            SQLSTATE_GENERAL_ERROR,
                            format!("failed to materialize insert undo record: {error}"),
                        )
                    })?;
                let after_table = working_catalog
                    .get_table(schema, table)
                    .map_err(map_catalog_error)?;
                let inserted_row = after_table
                    .rows
                    .iter()
                    .find(|row| {
                        row.created_transaction_id == transaction_id
                            && row.previous_version_row_id.is_none()
                            && row.values == *values
                            && !before_row_ids.contains(&row.row_id)
                    })
                    .ok_or_else(|| {
                        ProtocolError::new(
                            1105,
                            SQLSTATE_GENERAL_ERROR,
                            format!(
                                "failed to locate inserted row for undo logging on {}.{}",
                                schema, table
                            ),
                        )
                    })?;
                undo_mutations.push(UndoMutation::DeleteInsertedRow {
                    schema: schema.clone(),
                    table: table.clone(),
                    row_id: inserted_row.row_id,
                });
            }
            Mutation::UpdateRows {
                schema,
                table,
                predicates,
                limit,
                ..
            } => {
                let mut matched_rows = working_catalog
                    .scan_rows_with_predicates(schema, table, predicates)
                    .map_err(map_catalog_error)?
                    .table
                    .rows;
                if let Some(limit) = limit {
                    matched_rows.truncate(*limit);
                }
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|error| {
                        ProtocolError::new(
                            1105,
                            SQLSTATE_GENERAL_ERROR,
                            format!("failed to materialize update undo record: {error}"),
                        )
                    })?;
                let after_table = working_catalog
                    .get_table(schema, table)
                    .map_err(map_catalog_error)?;
                for before_row in matched_rows {
                    let after_row = after_table
                        .rows
                        .iter()
                        .find(|row| {
                            row.created_transaction_id == transaction_id
                                && row.previous_version_row_id == Some(before_row.row_id)
                        })
                        .ok_or_else(|| {
                            ProtocolError::new(
                                1105,
                                SQLSTATE_GENERAL_ERROR,
                                format!(
                                    "failed to locate updated row for undo logging on {}.{}",
                                    schema, table
                                ),
                            )
                        })?;
                    undo_mutations.push(UndoMutation::RestoreUpdatedRow {
                        schema: schema.clone(),
                        table: table.clone(),
                        before: before_row,
                        after_row_id: after_row.row_id,
                    });
                }
            }
            Mutation::DeleteRows {
                schema,
                table,
                predicates,
                limit,
            } => {
                let mut matched_rows = working_catalog
                    .scan_rows_with_predicates(schema, table, predicates)
                    .map_err(map_catalog_error)?
                    .table
                    .rows;
                if let Some(limit) = limit {
                    matched_rows.truncate(*limit);
                }
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|error| {
                        ProtocolError::new(
                            1105,
                            SQLSTATE_GENERAL_ERROR,
                            format!("failed to materialize delete undo record: {error}"),
                        )
                    })?;
                undo_mutations.extend(matched_rows.into_iter().map(|row| {
                    UndoMutation::RestoreDeletedRow {
                        schema: schema.clone(),
                        table: table.clone(),
                        row,
                    }
                }));
            }
            Mutation::CreateDatabase { name } => {
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::DropCreatedDatabase { name: name.clone() });
            }
            Mutation::DropDatabase { name } => {
                let tables: Vec<(String, TableCatalog)> = working_catalog
                    .list_tables_owned(name).unwrap_or_default()
                    .iter()
                    .filter_map(|t| working_catalog.get_table(name, t).ok().map(|tc| (t.to_string(), tc)))
                    .collect();
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::RestoreDroppedDatabase { name: name.clone(), tables });
            }
            Mutation::CreateTable { schema, table, .. } => {
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::DropCreatedTable { schema: schema.clone(), table: table.clone() });
            }
            Mutation::DropTable { schema, table } => {
                let table_catalog = working_catalog.get_table(schema, table).map_err(map_catalog_error)?;
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::RestoreDroppedTable {
                    schema: schema.clone(), table: table.clone(), table_catalog,
                });
            }
            Mutation::TruncateTable { schema, table } => {
                let rows = working_catalog.get_table(schema, table).map_err(map_catalog_error)?.rows.clone();
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::RestoreTruncatedRows {
                    schema: schema.clone(), table: table.clone(), rows,
                });
            }
            Mutation::AlterTableAddColumn { schema, table, column, .. } => {
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::UndoAddColumn {
                    schema: schema.clone(), table: table.clone(), column_name: column.name.clone(),
                });
            }
            Mutation::AlterTableDropColumn { schema, table, column_name } => {
                let tc = working_catalog.get_table(schema, table).map_err(map_catalog_error)?;
                let ordinal = tc.columns.iter().position(|c| c.name.eq_ignore_ascii_case(column_name)).unwrap_or(0);
                let col = tc.columns.get(ordinal).cloned().unwrap_or_else(|| ColumnCatalog {
                    name: column_name.clone(), data_type: "TEXT".to_string(), nullable: true, default_value: None, auto_increment: false,
                });
                let values: Vec<Option<String>> = tc.rows.iter().map(|row| row.values.get(ordinal).cloned()).collect();
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::UndoDropColumn {
                    schema: schema.clone(), table: table.clone(), column: col, ordinal, values,
                });
            }
            Mutation::AlterTableModifyColumn { schema, table, old_name, .. } => {
                let tc = working_catalog.get_table(schema, table).map_err(map_catalog_error)?;
                let old_column = tc.columns.iter().find(|c| c.name.eq_ignore_ascii_case(old_name))
                    .cloned()
                    .unwrap_or_else(|| ColumnCatalog { name: old_name.clone(), data_type: "TEXT".to_string(), nullable: true, default_value: None, auto_increment: false });
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::UndoModifyColumn {
                    schema: schema.clone(), table: table.clone(), old_name: old_name.clone(), old_column,
                });
            }
            Mutation::AlterTableSetColumnDefault { schema, table, column_name, .. } => {
                let tc = working_catalog.get_table(schema, table).map_err(map_catalog_error)?;
                let old_default = tc.columns.iter().find(|c| c.name.eq_ignore_ascii_case(column_name))
                    .and_then(|c| c.default_value.clone());
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::UndoSetColumnDefault {
                    schema: schema.clone(), table: table.clone(), column_name: column_name.clone(), old_default,
                });
            }
            Mutation::AlterTableRenameColumn { schema, table, old_name, new_name } => {
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::UndoRenameColumn {
                    schema: schema.clone(), table: table.clone(), old_name: old_name.clone(), new_name: new_name.clone(),
                });
            }
            Mutation::RenameTable { schema, table, new_schema, new_table } => {
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::UndoRenameTable {
                    schema: new_schema.clone(), table: new_table.clone(),
                    old_schema: schema.clone(), old_table: table.clone(),
                });
            }
            Mutation::CreateIndex { schema, table, index_name, .. } => {
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::UndoCreateIndex {
                    schema: schema.clone(), table: table.clone(), index_name: index_name.clone(),
                });
            }
            Mutation::DropIndex { schema, table, index_name } => {
                let tc = working_catalog.get_table(schema, table).map_err(map_catalog_error)?;
                let index = tc.indexes.iter().find(|i| i.name.eq_ignore_ascii_case(index_name))
                    .cloned()
                    .unwrap_or_else(|| IndexCatalog { name: index_name.clone(), columns: vec![], unique: false, entries: BTreeMap::new(), btree: None });
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::UndoDropIndex {
                    schema: schema.clone(), table: table.clone(), index,
                });
            }
            Mutation::CreateUser { username, .. } => {
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::DropCreatedUser { username: username.clone() });
            }
            Mutation::DropUser { username } => {
                let user = working_catalog.get_user(username).map_err(map_catalog_error)?;
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::RestoreDroppedUser {
                    username: user.username.clone(),
                    password_verifier: user.password_verifier.clone(),
                    superuser: user.superuser,
                });
            }
            Mutation::AlterUser { username, .. } => {
                let user = working_catalog.get_user(username).map_err(map_catalog_error)?;
                let old_password_verifier = user.password_verifier.clone();
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::UndoAlterUser {
                    username: username.clone(),
                    old_password_verifier,
                });
            }
            Mutation::GrantPrivilege { username, privilege, database, table } => {
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::UndoGrantPrivilege {
                    username: username.clone(), privilege: *privilege,
                    database: database.clone(), table: table.clone(),
                });
            }
            Mutation::RevokePrivilege { username, privilege, database, table } => {
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                undo_mutations.push(UndoMutation::UndoRevokePrivilege {
                    username: username.clone(), privilege: *privilege,
                    database: database.clone(), table: table.clone(),
                });
            }
            // DDL for stored procedures / triggers / events: no row-level undo needed;
            // just apply the mutation so the catalog view stays consistent.
            Mutation::CreateProcedure { .. }
            | Mutation::DropProcedure { .. }
            | Mutation::CreateTrigger { .. }
            | Mutation::DropTrigger { .. }
            | Mutation::CreateEvent { .. }
            | Mutation::DropEvent { .. }
            | Mutation::AlterTableComment { .. } => {
                apply_mutation_with_transaction_id(&mut working_catalog, mutation, transaction_id)
                    .map_err(|e| ProtocolError::new(1105, SQLSTATE_GENERAL_ERROR, format!("undo materialize: {e}")))?;
                // No undo record emitted for DDL: the checkpoint will reflect the final state.
            }
        }
    }

    if undo_mutations.is_empty() {
        return Ok(None);
    }

    undo_mutations.reverse();
    Ok(Some(UndoRecord {
        transaction_id,
        mutations: undo_mutations,
    }))
}
