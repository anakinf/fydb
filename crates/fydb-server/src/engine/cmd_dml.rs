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
    AlterTableAction, Assignment, Expr, BinaryOperator, BoolOperator,
    IsolationLevelSpec, MinimalStatement, ObjectName, OrderBy,
    Predicate, PredicateOperator as SqlPredicateOperator, SelectAggregate, SelectAggregateItem,
    SelectJoin, SelectJoinType, SelectProjection, SetScope, SubqueryPredicate, parse_minimal,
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
        MinimalStatement::InsertInto {
            name,
            replace,
            ignore,
            columns,
            rows,
            on_duplicate_assignments,
        } => {
            let (schema, table) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            check_privilege(state, session, Privilege::Insert, &schema, &table)?;
            let (full_rows, table_columns) = state.read_catalog(session, |catalog| {
                let table_catalog = catalog.get_table(&schema, &table).map_err(map_catalog_error)?;
                let built_rows: Vec<Vec<String>> = rows.iter()
                    .map(|row| build_insert_values(&table_catalog.columns, columns.as_deref(), row))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok((built_rows, table_catalog.columns.clone()))
            })?;
            // Check gap lock conflicts for each row being inserted
            for values in &full_rows {
                state.check_gap_lock_conflict(session, &schema, &table, &table_columns, values)?;
            }
            let lock_mutations = if replace || !on_duplicate_assignments.is_empty() {
                vec![Mutation::DeleteRows {
                    schema: schema.clone(),
                    table: table.clone(),
                    predicates: Vec::new(),
                    limit: None,
                }]
            } else {
                full_rows
                    .iter()
                    .cloned()
                    .map(|values| Mutation::InsertRow {
                        schema: schema.clone(),
                        table: table.clone(),
                        values,
                    })
                    .collect::<Vec<_>>()
            };
            let inserted = state.apply_catalog_change_dynamic(
                session,
                lock_mutations,
                |catalog, transaction_id| {
                    let mut inserted_rows = 0_u64;
                    let mut actual_mutations = Vec::new();
                    // Wire AUTO_INCREMENT: patch empty/zero values for auto_increment columns
                    let auto_inc_cols: Vec<usize> = {
                        let tc = catalog.get_table(&schema, &table).map_err(map_catalog_error)?;
                        tc.columns.iter().enumerate()
                            .filter(|(_, c)| c.auto_increment)
                            .map(|(i, _)| i)
                            .collect()
                    };
                    for values in &full_rows {
                        let mut values = values.clone();
                        if !auto_inc_cols.is_empty() {
                            let table_snapshot = catalog.get_table(&schema, &table)
                                .map_err(map_catalog_error)?;
                            for &col_idx in &auto_inc_cols {
                                if let Some(val) = values.get(col_idx) {
                                    if val == fydb_storage::NULL_SENTINEL || val == "0" || val.eq_ignore_ascii_case("NULL") {
                                        let next_id = table_snapshot
                                            .rows
                                            .iter()
                                            .filter(|row| row.is_live())
                                            .filter_map(|row| row.values.get(col_idx))
                                            .filter_map(|v| v.parse::<u64>().ok())
                                            .max()
                                            .unwrap_or(0)
                                            .saturating_add(1);
                                        values[col_idx] = next_id.to_string();
                                    }
                                }
                            }
                        }
                        match catalog.insert_row_versioned(&schema, &table, values.clone(), transaction_id)
                        {
                            Ok(()) => {
                                inserted_rows += 1;
                                actual_mutations.push(Mutation::InsertRow {
                                    schema: schema.clone(),
                                    table: table.clone(),
                                    values: values.clone(),
                                });
                            }
                            Err(CatalogError::UniqueIndexViolation(_)) if ignore => {}
                            Err(CatalogError::UniqueIndexViolation(_)) if replace => {
                                while let Some(conflict) = catalog
                                    .find_unique_conflict(&schema, &table, &values)
                                    .map_err(map_catalog_error)?
                                {
                                    let deleted = catalog
                                        .delete_rows_versioned(
                                            &schema,
                                            &table,
                                            &conflict.predicates,
                                            transaction_id,
                                        )
                                        .map_err(map_catalog_error)? as u64;
                                    if deleted == 0 {
                                        break;
                                    }
                                    inserted_rows += deleted;
                                    actual_mutations.push(Mutation::DeleteRows {
                                        schema: schema.clone(),
                                        table: table.clone(),
                                        predicates: conflict.predicates,
                                        limit: None,
                                    });
                                }
                                catalog
                                    .insert_row_versioned(
                                        &schema,
                                        &table,
                                        values.clone(),
                                        transaction_id,
                                    )
                                    .map_err(map_catalog_error)?;
                                inserted_rows += 1;
                                actual_mutations.push(Mutation::InsertRow {
                                    schema: schema.clone(),
                                    table: table.clone(),
                                    values: values.clone(),
                                });
                            }
                            Err(CatalogError::UniqueIndexViolation(_))
                                if !on_duplicate_assignments.is_empty() =>
                            {
                                let conflict = catalog
                                    .find_unique_conflict(&schema, &table, &values)
                                    .map_err(map_catalog_error)?
                                    .ok_or_else(|| {
                                        ProtocolError::new(
                                            1105,
                                            SQLSTATE_GENERAL_ERROR,
                                            "duplicate key detected but conflicting row was not found",
                                        )
                                    })?;
                                let updates = on_duplicate_assignments
                                    .iter()
                                    .map(assignment_to_storage)
                                    .collect::<Vec<_>>();
                                catalog
                                    .update_rows_versioned(
                                        &schema,
                                        &table,
                                        &updates,
                                        &conflict.predicates,
                                        transaction_id,
                                    )
                                    .map_err(map_catalog_error)?;
                                actual_mutations.push(Mutation::UpdateRows {
                                    schema: schema.clone(),
                                    table: table.clone(),
                                    updates,
                                    predicates: conflict.predicates,
                                    limit: None,
                                });
                                inserted_rows += 2;
                            }
                            Err(error) => return Err(map_catalog_error(error)),
                        }
                    }
                    Ok((inserted_rows, actual_mutations))
                },
            )?;

            let mut ok = OkPacket::new(format!(
                "{} row{} inserted into '{}.{}'",
                inserted,
                if inserted == 1 { "" } else { "s" },
                schema,
                table
            ));
            ok.affected_rows = inserted;
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::SelectAllFrom {
            distinct,
            selected_columns,
            aggregates,
            name,
            base_alias,
            joins,
            predicates,
            subquery_predicates,
            or_groups,
            group_by,
            having,
            order_by,
            limit,
        } => {
            if !joins.is_empty() {
                if !aggregates.is_empty() || !group_by.is_empty() || !having.is_empty() {
                    return Err(ProtocolError::new(
                        1235,
                        SQLSTATE_NOT_SUPPORTED,
                        "FYDB JOIN currently supports projection/filter/order/limit only",
                    ));
                }
                return Ok(ExecutionOutcome::Resultset(multi_join_table_resultset(
                    state,
                    session,
                    &name,
                    base_alias.as_deref(),
                    &joins,
                    &selected_columns,
                    &predicates,
                    &order_by,
                    limit,
                    distinct,
                )?));
            }
            let (schema, table_name) = resolve_object_name(session, &name)?;
            check_privilege(state, session, Privilege::Select, &schema, &table_name)?;
            // Strip table prefix from predicate columns for single-table queries
            // so that `table.col = value` resolves to `col = value`.
            let predicates = strip_table_prefix_from_predicates(&predicates, &table_name);
            let or_groups: Vec<(Vec<Predicate>, Vec<SubqueryPredicate>)> = or_groups.iter().map(|(preds, subs)| {
                (strip_table_prefix_from_predicates(preds, &table_name), subs.clone())
            }).collect();
            validate_select_aggregate_shape(&selected_columns, &aggregates, &group_by, &having)?;
            let rewritten_group_by = rewrite_group_by_aliases(&group_by, &selected_columns);
            let rewritten_order_by =
                rewrite_order_by_aliases(&order_by, &selected_columns, &aggregates);
            if let Some(view) = system_schema_view(state, session, &schema, &table_name)? {
                return Ok(ExecutionOutcome::Resultset(
                    system_view_to_resultset(
                        &schema,
                        &view,
                        &selected_columns,
                        &aggregates,
                        &predicates,
                        &rewritten_group_by,
                        &having,
                        if group_by.is_empty() && aggregates.is_empty() {
                            &rewritten_order_by
                        } else {
                            &order_by
                        },
                        limit,
                    )?,
                ));
            }
            let storage_predicates = predicates_to_storage(&predicates);
            // When OR groups are present, skip storage pushdown and filter in memory
            let scan_predicates = if or_groups.is_empty() { &storage_predicates[..] } else { &[][..] };
            // Check if this is a view and delegate to load_table_or_view
            let is_view = state.read_catalog(session, |catalog| {
                Ok(catalog.get_view(&schema, &table_name).is_some())
            })?;
            if is_view
                && group_by.is_empty()
                && aggregates.is_empty()
                && having.is_empty()
                && subquery_predicates.is_empty()
            {
                let vt = load_table_or_view(state, session, &schema, &table_name)?;
                let mut rows: Vec<Vec<Option<String>>> = vt.rows.iter().map(|r| {
                    r.values.iter().cloned().map(Some).collect()
                }).collect();
                // Filter by predicates
                let mut filtered_rows = filter_optional_text_rows_by_predicates(&vt.columns, &rows, &predicates)?;
                // Sort
                let rewritten_view_order_by = rewrite_order_by_aliases(&order_by, &selected_columns, &aggregates);
                sort_optional_text_rows(&vt.columns, &mut filtered_rows, &rewritten_view_order_by)?;
                apply_limit(&mut filtered_rows, limit);
                let mut result = if has_expr_projections(&selected_columns) {
                    project_optional_with_expressions(&schema, &table_name, &vt.columns, &filtered_rows, &selected_columns)?
                } else {
                    project_optional_text_resultset(&schema, &table_name, &vt.columns, &filtered_rows, &selected_columns)?
                };
                // Propagate PK flags from the view's virtual index (inherited from the underlying table)
                apply_table_column_flags(&mut result.columns, &vt.indexes);
                if distinct {
                    dedup_resultset(&mut result);
                }
                return Ok(ExecutionOutcome::Resultset(result));
            }
            if group_by.is_empty()
                && selected_columns.is_empty()
                && !aggregates.is_empty()
                && subquery_predicates.is_empty()
                && or_groups.is_empty()
                && let Some(resultset) = try_index_single_aggregate_resultset(
                    state,
                    session,
                    &schema,
                    &table_name,
                    &storage_predicates,
                    &aggregates,
                    &having,
                    &order_by,
                    limit,
                )?
            {
                return Ok(ExecutionOutcome::Resultset(resultset));
            }
            let required_columns = if group_by.is_empty() && aggregates.is_empty() && having.is_empty() {
                covering_required_columns(&selected_columns, &rewritten_order_by, &predicates)
            } else {
                Vec::new()
            };
            let table_scan = state.read_catalog(session, |catalog| {
                catalog
                    .scan_rows_with_predicates_and_required_columns(
                        &schema,
                        &table_name,
                        scan_predicates,
                        &required_columns,
                    )
                    .map_err(map_catalog_error)
            })?;
            // In REPEATABLE READ, acquire gap locks to prevent phantom inserts.
            state.acquire_gap_locks_for_scan(session, &schema, &table_name, scan_predicates);
            let mut table = table_scan.table;
            // Evaluate subquery predicates (IN, NOT IN, EXISTS, NOT EXISTS).
            if !subquery_predicates.is_empty() {
                for spred in &subquery_predicates {
                    match spred {
                        fydb_sql::SubqueryPredicate::InSubquery { column, negated, sql } => {
                            // Execute the subquery and collect first-column values.
                            let inner_values: std::collections::HashSet<String> =
                                match execute_query(state, session, sql)? {
                                    ExecutionOutcome::Resultset(rs) => rs
                                        .rows
                                        .iter()
                                        .filter_map(|r| r.first().and_then(|v| v.as_deref()).map(|s| s.to_string()))
                                        .collect(),
                                    _ => std::collections::HashSet::new(),
                                };                            let col_idx = table.columns.iter().position(|c| c.name.eq_ignore_ascii_case(column));
                            if let Some(col_idx) = col_idx {
                                table.rows.retain(|row| {
                                    let val = row.values.get(col_idx).map(|v| v.as_str()).unwrap_or("");
                                    let in_set = inner_values.contains(val);
                                    if *negated { !in_set } else { in_set }
                                });
                            }
                        }
                        fydb_sql::SubqueryPredicate::Exists { negated, sql } => {
                            if subquery_references_outer_columns(sql, &table_name, &table.columns) {
                                let mut kept_rows = Vec::with_capacity(table.rows.len());
                                for row in table.rows.drain(..) {
                                    let bound_sql = bind_correlated_subquery_sql(
                                        sql,
                                        &table_name,
                                        &table.columns,
                                        &row.values,
                                    );
                                    let has_rows = match execute_query(state, session, &bound_sql)? {
                                        ExecutionOutcome::Resultset(rs) => !rs.rows.is_empty(),
                                        ExecutionOutcome::Ok(_) => false,
                                    };
                                    let keep = if *negated { !has_rows } else { has_rows };
                                    if keep {
                                        kept_rows.push(row);
                                    }
                                }
                                table.rows = kept_rows;
                            } else {
                                let has_rows = match execute_query(state, session, sql)? {
                                    ExecutionOutcome::Resultset(rs) => !rs.rows.is_empty(),
                                    ExecutionOutcome::Ok(_) => false,
                                };
                                let keep = if *negated { !has_rows } else { has_rows };
                                if !keep {
                                    table.rows.clear();
                                }
                            }
                        }
                        fydb_sql::SubqueryPredicate::InList { column, negated, values } => {
                            let value_set: std::collections::HashSet<&str> =
                                values.iter().map(|v| v.as_str()).collect();
                            let col_idx = table.columns.iter().position(|c| c.name.eq_ignore_ascii_case(column));
                            if let Some(col_idx) = col_idx {
                                table.rows.retain(|row| {
                                    let val = row.values.get(col_idx).map(|v| v.as_str()).unwrap_or("");
                                    let in_set = value_set.contains(val);
                                    if *negated { !in_set } else { in_set }
                                });
                            }
                        }
                    }
                }
            }
            // Apply OR group filtering when WHERE has top-level OR
            if !or_groups.is_empty() && subquery_predicates.is_empty() {
                let columns = table.columns.clone();
                table.rows.retain(|row| {
                    let single = vec![row.values.clone()];
                    // Primary AND group
                    let primary_pass = predicates.is_empty() ||
                        filter_text_rows_by_predicates(&columns, &single, &predicates)
                            .map_or(false, |r| !r.is_empty());
                    if primary_pass { return true; }
                    // Each additional OR group
                    for (or_preds, _or_sq) in &or_groups {
                        let or_pass = or_preds.is_empty() ||
                            filter_text_rows_by_predicates(&columns, &single, or_preds)
                                .map_or(false, |r| !r.is_empty());
                        if or_pass { return true; }
                    }
                    false
                });
            }
            let order_by_satisfied_by_index = order_by_matches_access_path(
                &table.columns,
                &table.indexes,
                &table_scan.access_path,
                &predicates,
                &rewritten_order_by,
            )?;
            if !group_by.is_empty() {
                return Ok(ExecutionOutcome::Resultset(group_table_resultset(
                    &schema,
                    &table_name,
                    &table.columns,
                    &table.rows,
                    &selected_columns,
                    &aggregates,
                    &rewritten_group_by,
                    &having,
                    &order_by,
                    limit,
                )?));
            }
            if !aggregates.is_empty() {
                return Ok(ExecutionOutcome::Resultset(aggregate_table_resultset(
                    &schema,
                    &table_name,
                    &table.columns,
                    &table.rows,
                    &aggregates,
                    &having,
                    &order_by,
                    limit,
                )?));
            }
            if !having.is_empty() {
                return Err(ProtocolError::new(
                    1235,
                    SQLSTATE_NOT_SUPPORTED,
                    "HAVING currently requires GROUP BY or aggregate functions",
                ));
            }
            if order_by_satisfied_by_index {
                apply_index_order_direction(&mut table.rows, &rewritten_order_by);
            } else if !rewritten_order_by.is_empty() {
                sort_table_rows(&table.columns, &mut table.rows, &rewritten_order_by)?;
            } else if let Some(pk_idx) = table.indexes.iter().find(|i| i.name == "PRIMARY") {
                // No explicit ORDER BY: default to primary key order (like MySQL InnoDB)
                let pk_order: Vec<OrderBy> = pk_idx.columns.iter().map(|col| OrderBy {
                    column: col.clone(),
                    descending: false,
                }).collect();
                sort_table_rows(&table.columns, &mut table.rows, &pk_order)?;
            }
            apply_limit(&mut table.rows, limit);
            let mut resultset = if has_expr_projections(&selected_columns) {
                project_with_expressions(
                    &schema,
                    &table_name,
                    &table.columns,
                    &table.rows,
                    &selected_columns,
                )?
            } else {
                project_table_resultset(
                    &schema,
                    &table_name,
                    &table.columns,
                    &table.rows,
                    &selected_columns,
                )?
            };
            // Set PRI_KEY / UNIQUE_KEY / MULTIPLE_KEY flags so GUI clients (TablePlus, etc.)
            // can identify the primary key and generate correct UPDATE/DELETE statements.
            apply_table_column_flags(&mut resultset.columns, &table.indexes);
            if distinct {
                dedup_resultset(&mut resultset);
            }
            Ok(ExecutionOutcome::Resultset(resultset))
        }

        MinimalStatement::Update {
            name,
            assignments,
            predicates,
            order_by,
            limit,
        } => {
            let (schema, table) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            check_privilege(state, session, Privilege::Update, &schema, &table)?;
            if !order_by.is_empty() {
                return Err(ProtocolError::new(
                    1235,
                    SQLSTATE_NOT_SUPPORTED,
                    "UPDATE ... ORDER BY is not supported yet",
                ));
            }
            let predicates = strip_table_prefix_from_predicates(&predicates, &table);
            // Validate assignment values against column type constraints
            let table_columns = state.read_catalog(session, |catalog| {
                let t = catalog.get_table(&schema, &table).map_err(map_catalog_error)?;
                Ok(t.columns.clone())
            })?;
            validate_update_assignments(&table_columns, &assignments)?;
            let updates = assignments
                .iter()
                .map(assignment_to_storage)
                .collect::<Vec<_>>();
            let predicates = predicates_to_storage(&predicates);
            let affected = state.apply_catalog_change(
                session,
                vec![Mutation::UpdateRows {
                    schema: schema.clone(),
                    table: table.clone(),
                    updates: updates.clone(),
                    predicates: predicates.clone(),
                    limit,
                }],
                |catalog, transaction_id| {
                    catalog
                        .update_rows_versioned_limited(
                            &schema,
                            &table,
                            &updates,
                            &predicates,
                            limit,
                            transaction_id,
                        )
                        .map_err(map_catalog_error)
                },
            )?;

            let mut ok = OkPacket::new(format!(
                "{affected} row(s) updated in '{}.{}'",
                schema, table
            ));
            ok.affected_rows = affected as u64;
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::DeleteFrom {
            name,
            predicates,
            subquery_predicates,
            order_by,
            limit,
        } => {
            let (schema, table) = resolve_object_name(session, &name)?;
            ensure_writable_schema(&schema)?;
            check_privilege(state, session, Privilege::Delete, &schema, &table)?;
            if !order_by.is_empty() {
                return Err(ProtocolError::new(
                    1235,
                    SQLSTATE_NOT_SUPPORTED,
                    "DELETE ... ORDER BY is not supported yet",
                ));
            }
            let predicates = strip_table_prefix_from_predicates(&predicates, &table);

            let affected = if subquery_predicates.is_empty() {
                // Fast path: no IN/NOT IN predicates — use storage-level DELETE
                let storage_predicates = predicates_to_storage(&predicates);
                state.apply_catalog_change(
                    session,
                    vec![Mutation::DeleteRows {
                        schema: schema.clone(),
                        table: table.clone(),
                        predicates: storage_predicates.clone(),
                        limit,
                    }],
                    |catalog, transaction_id| {
                        catalog
                            .delete_rows_versioned_limited(
                                &schema,
                                &table,
                                &storage_predicates,
                                limit,
                                transaction_id,
                            )
                            .map_err(map_catalog_error)
                    },
                )?
            } else {
                // Slow path: IN/NOT IN list predicates — load candidates in memory and filter
                let storage_predicates = predicates_to_storage(&predicates);
                // Load candidate rows
                let (columns, candidate_rows) = state.read_catalog(session, |catalog| {
                    let t = catalog.get_table(&schema, &table).map_err(map_catalog_error)?;
                    let cols = t.columns.clone();
                    let rows: Vec<(u64, Vec<String>)> = t.rows.iter()
                        .filter(|row| row.is_live())
                        .map(|row| (row.row_id, row.values.clone()))
                        .collect();
                    Ok::<_, ProtocolError>((cols, rows))
                })?;

                // Filter rows: check simple predicates per-row, then subquery predicates
                let mut matching_row_ids: Vec<u64> = Vec::new();
                'outer: for (row_id, vals) in candidate_rows.iter() {
                    // Check simple predicates (evaluate each row individually to avoid alignment bugs)
                    if !predicates.is_empty() {
                        let single_row = vec![vals.clone()];
                        let passed = filter_text_rows_by_predicates(&columns, &single_row, &predicates)?;
                        if passed.is_empty() {
                            continue;
                        }
                    }
                    // Check subquery predicates (IN/NOT IN list)
                    for sp in &subquery_predicates {
                        use fydb_sql::ast::SubqueryPredicate;
                        match sp {
                            SubqueryPredicate::InList { column, negated, values } => {
                                let idx = columns.iter().position(|c| c.name.eq_ignore_ascii_case(&column));
                                let col_val = idx.and_then(|i| vals.get(i)).cloned().unwrap_or_default();
                                let found = values.iter().any(|v| v.eq_ignore_ascii_case(&col_val));
                                if *negated && found { continue 'outer; }
                                if !*negated && !found { continue 'outer; }
                            }
                            SubqueryPredicate::InSubquery { .. } |
                            SubqueryPredicate::Exists { .. } => {
                                return Err(ProtocolError::new(1235, SQLSTATE_NOT_SUPPORTED,
                                    "Subquery predicates in DELETE are not yet supported"));
                            }
                        }
                    }
                    matching_row_ids.push(*row_id);
                }

                let max = limit.unwrap_or(usize::MAX);
                matching_row_ids.truncate(max);

                // Delete all matching rows in a single transaction
                state.apply_catalog_change(
                    session,
                    vec![Mutation::DeleteRows {
                        schema: schema.clone(),
                        table: table.clone(),
                        predicates: storage_predicates,
                        limit,
                    }],
                    |catalog, transaction_id| {
                        let mut total_deleted = 0usize;
                        for &row_id in &matching_row_ids {
                            total_deleted += catalog.delete_row_by_id_versioned(&schema, &table, row_id, transaction_id)
                                .map_err(map_catalog_error)?;
                        }
                        Ok::<_, ProtocolError>(total_deleted)
                    },
                )?
            };

            let mut ok = OkPacket::new(format!(
                "{affected} row(s) deleted from '{}.{}'",
                schema, table
            ));
            ok.affected_rows = affected as u64;
            ok.status_flags = session_status_flags(session);
            Ok(ExecutionOutcome::Ok(ok))
        }

        MinimalStatement::Union { left, right, all } => {
            let left_result = execute_query(state, session, &format!("{}", reconstruct_select(&left)))?;
            let right_result = execute_query(state, session, &format!("{}", reconstruct_select(&right)))?;
            match (left_result, right_result) {
                (ExecutionOutcome::Resultset(mut left_rs), ExecutionOutcome::Resultset(right_rs)) => {
                    // Append right rows
                    left_rs.rows.extend(right_rs.rows);
                    if !all {
                        dedup_resultset(&mut left_rs);
                    }
                    Ok(ExecutionOutcome::Resultset(left_rs))
                }
                _ => Err(ProtocolError::new(1235, SQLSTATE_NOT_SUPPORTED, "UNION requires two SELECT statements")),
            }
        }

        stmt => unreachable!("Unexpected statement in dml handler: {:?}", stmt),
    }
}

/// Strip `table.` prefix from predicate column names in single-table queries
/// so that e.g. `emp_dept.emp_id = 1` becomes `emp_id = 1`.
fn strip_table_prefix_from_predicates(predicates: &[Predicate], table_name: &str) -> Vec<Predicate> {
    let prefix = format!("{}.", table_name);
    predicates.iter().map(|p| {
        if p.column.to_ascii_lowercase().starts_with(&prefix.to_ascii_lowercase()) {
            Predicate {
                column: p.column[prefix.len()..].to_string(),
                operator: p.operator.clone(),
                value: p.value.clone(),
            }
        } else {
            p.clone()
        }
    }).collect()
}

fn subquery_references_outer_columns(
    sql: &str,
    outer_table: &str,
    outer_columns: &[ColumnCatalog],
) -> bool {
    outer_columns.iter().any(|column| {
        contains_ascii_case_insensitive(sql, &format!("{}.{}", outer_table, column.name))
    })
}

fn bind_correlated_subquery_sql(
    sql: &str,
    outer_table: &str,
    outer_columns: &[ColumnCatalog],
    outer_values: &[String],
) -> String {
    let mut bound = sql.to_string();
    for (index, column) in outer_columns.iter().enumerate() {
        let token = format!("{}.{}", outer_table, column.name);
        let replacement = to_sql_literal(outer_values.get(index).map(String::as_str).unwrap_or(""));
        bound = replace_ascii_case_insensitive_all(&bound, &token, &replacement);
    }
    bound
}

fn to_sql_literal(value: &str) -> String {
    if value == fydb_storage::NULL_SENTINEL {
        return "NULL".to_string();
    }
    if value.parse::<i64>().is_ok() || value.parse::<f64>().is_ok() {
        return value.to_string();
    }
    let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
    format!("'{}'", escaped)
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

fn replace_ascii_case_insensitive_all(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let hay_lower = haystack.to_ascii_lowercase();
    let needle_lower = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut cursor = 0usize;
    while let Some(offset) = hay_lower[cursor..].find(&needle_lower) {
        let start = cursor + offset;
        let end = start + needle.len();
        out.push_str(&haystack[cursor..start]);
        out.push_str(replacement);
        cursor = end;
    }
    out.push_str(&haystack[cursor..]);
    out
}
