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
use super::helpers::{column_to_result_column, resolve_object_name, map_catalog_error};
use super::runtime_views::{
    compare_text_values, filter_text_rows_by_predicates,
    filter_optional_text_rows_by_predicates, text_like_matches,
};
use super::schema_views::{system_schema_view, is_system_schema, quote_identifier};

pub fn project_table_resultset(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    rows: &[Row],
    selected_columns: &[SelectProjection],
) -> Result<TextResultset, ProtocolError> {
    let projection_names = projection_base_names(selected_columns);
    let projection = resolve_projection(columns, &projection_names)?;
    let orig_columns = columns; // keep reference before shadowing
    let columns = if selected_columns.is_empty() {
        projection
            .iter()
            .map(|index| column_to_result_column(schema, table_name, &orig_columns[*index]))
            .collect()
    } else {
        projection
            .iter()
            .zip(selected_columns.iter())
            .map(|(index, projection)| {
                let mut column = column_to_result_column(schema, table_name, &orig_columns[*index]);
                if let Some(alias) = projection.alias.as_ref() {
                    column.name = alias.clone();
                }
                column
            })
            .collect()
    };
    let rows = rows
        .iter()
        .map(|row| {
            projection
                .iter()
                .map(|index| {
                    match row.values.get(*index) {
                        // NULL sentinel for nullable columns
                        Some(v) if v == fydb_storage::NULL_SENTINEL && orig_columns.get(*index).map_or(false, |c| c.nullable) => None,
                        other => other.cloned(),
                    }
                })
                .collect()
        })
        .collect();
    Ok(TextResultset { columns, rows })
}

pub fn project_text_resultset(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    rows: &[Vec<String>],
    selected_columns: &[SelectProjection],
) -> Result<TextResultset, ProtocolError> {
    let projection_names = projection_base_names(selected_columns);
    let projection = resolve_projection(columns, &projection_names)?;
    let columns = if selected_columns.is_empty() {
        projection
            .iter()
            .map(|index| column_to_result_column(schema, table_name, &columns[*index]))
            .collect()
    } else {
        projection
            .iter()
            .zip(selected_columns.iter())
            .map(|(index, projection)| {
                let mut column = column_to_result_column(schema, table_name, &columns[*index]);
                if let Some(alias) = projection.alias.as_ref() {
                    column.name = alias.clone();
                }
                column
            })
            .collect()
    };
    let rows = rows
        .iter()
        .map(|row| {
            projection
                .iter()
                .map(|index| row.get(*index).cloned())
                .collect()
        })
        .collect();
    Ok(TextResultset { columns, rows })
}

pub fn project_optional_text_resultset(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    rows: &[Vec<Option<String>>],
    selected_columns: &[SelectProjection],
) -> Result<TextResultset, ProtocolError> {
    let projection_names = projection_base_names(selected_columns);
    let projection = resolve_projection(columns, &projection_names)?;
    let columns = if selected_columns.is_empty() {
        projection
            .iter()
            .map(|index| column_to_result_column(schema, table_name, &columns[*index]))
            .collect()
    } else {
        projection
            .iter()
            .zip(selected_columns.iter())
            .map(|(index, projection)| {
                let mut column = column_to_result_column(schema, table_name, &columns[*index]);
                if let Some(alias) = projection.alias.as_ref() {
                    column.name = alias.clone();
                }
                column
            })
            .collect()
    };
    let rows = rows
        .iter()
        .map(|row| {
            projection
                .iter()
                .map(|index| row.get(*index).cloned().flatten())
                .collect()
        })
        .collect();
    Ok(TextResultset { columns, rows })
}

pub fn join_table_resultset(
    state: &ServerState,
    session: &SessionState,
    left_name: &ObjectName,
    join: &SelectJoin,
    selected_columns: &[SelectProjection],
    predicates: &[Predicate],
    order_by: &[OrderBy],
    limit: Option<usize>,
) -> Result<TextResultset, ProtocolError> {
    let (left_schema, left_table_name) = resolve_object_name(session, left_name)?;
    let (right_schema, right_table_name) = resolve_object_name(session, &join.name)?;
    if system_schema_view(state, session, &left_schema, &left_table_name)?.is_some()
        || system_schema_view(state, session, &right_schema, &right_table_name)?.is_some()
    {
        return Err(ProtocolError::new(
            1235,
            SQLSTATE_NOT_SUPPORTED,
            "FYDB INNER JOIN currently supports user tables only",
        ));
    }

    let (left_table, right_table) = state.read_catalog(session, |catalog| {
        Ok((
            catalog
                .scan_rows_with_predicates(&left_schema, &left_table_name, &[])
                .map_err(map_catalog_error)?
                .table,
            catalog
                .scan_rows_with_predicates(&right_schema, &right_table_name, &[])
                .map_err(map_catalog_error)?
                .table,
        ))
    })?;

    let left_join_index =
        resolve_join_column_index(&left_table.columns, &left_table_name, &join.left_column)?;
    let right_join_index =
        resolve_join_column_index(&right_table.columns, &right_table_name, &join.right_column)?;

    // Check if the right table has an index covering the join column for NLJ.
    let right_index_on_join_col = right_table.indexes.iter().find(|idx| {
        idx.columns
            .first()
            .map(|c| c.eq_ignore_ascii_case(&join.right_column))
            .unwrap_or(false)
    });

    let combined_columns = joined_columns(
        &left_table_name,
        &left_table.columns,
        &right_table_name,
        &right_table.columns,
    );
    let mut joined_rows = Vec::new();
    let right_rows_by_key =
        build_join_key_map(&right_table, right_join_index, &right_table.columns[right_join_index].data_type);

    // Build a row_id → row index map for index NLJ lookups.
    let right_row_id_to_idx: std::collections::HashMap<u64, usize> = right_table
        .rows
        .iter()
        .enumerate()
        .map(|(idx, row)| (row.row_id, idx))
        .collect();

    for left_row in &left_table.rows {
        let Some(left_value) = left_row.values.get(left_join_index) else {
            continue;
        };
        let join_key = normalize_join_key(&left_table.columns[left_join_index].data_type, left_value);

        // Use index NLJ when the right table has an index on the join column.
        let right_rows_for_key: Vec<&Row> = if let Some(idx_cat) = right_index_on_join_col {
            let row_ids_opt = idx_cat.btree.as_ref()
                .and_then(|bt| bt.get(&join_key))
                .or_else(|| idx_cat.entries.get(&join_key).cloned());
            if let Some(row_ids) = row_ids_opt {
                row_ids
                    .iter()
                    .filter_map(|rid| right_row_id_to_idx.get(rid).and_then(|&i| right_table.rows.get(i)))
                    .collect()
            } else {
                Vec::new()
            }
        } else {
            // Fall back to hash-key map built from full scan.
            right_rows_by_key.get(&join_key).map(|v| v.as_slice()).unwrap_or(&[]).to_vec()
        };

        let mut matched = false;
        for right_row in right_rows_for_key {
                let Some(right_value) = right_row.values.get(right_join_index) else {
                    continue;
                };
                if compare_text_values(
                    &left_table.columns[left_join_index].data_type,
                    left_value,
                    right_value,
                ) == CmpOrdering::Equal
                {
                    let mut row = left_row.values.iter().cloned().map(Some).collect::<Vec<_>>();
                    row.extend(right_row.values.iter().cloned().map(Some));
                    joined_rows.push(row);
                    matched = true;
                }
        }
        if !matched && join.join_type == SelectJoinType::Left {
            let mut row = left_row.values.iter().cloned().map(Some).collect::<Vec<_>>();
            row.extend((0..right_table.columns.len()).map(|_| None));
            joined_rows.push(row);
        }
    }

    let mut joined_rows =
        filter_optional_text_rows_by_predicates(&combined_columns, &joined_rows, predicates)?;
    sort_optional_text_rows(&combined_columns, &mut joined_rows, order_by)?;
    apply_limit(&mut joined_rows, limit);
    project_optional_text_resultset("", "", &combined_columns, &joined_rows, selected_columns)
}

pub fn build_join_key_map<'a>(
    table: &'a TableCatalog,
    join_column_index: usize,
    data_type: &str,
) -> BTreeMap<String, Vec<&'a Row>> {
    let mut rows_by_key = BTreeMap::new();
    for row in &table.rows {
        let Some(value) = row.values.get(join_column_index) else {
            continue;
        };
        rows_by_key
            .entry(normalize_join_key(data_type, value))
            .or_insert_with(Vec::new)
            .push(row);
    }
    rows_by_key
}

pub fn normalize_join_key(data_type: &str, value: &str) -> String {
    match data_type.to_ascii_uppercase().as_str() {
        "INT" | "INTEGER" | "BIGINT" => value
            .parse::<i64>()
            .map(|parsed| parsed.to_string())
            .unwrap_or_else(|_| value.to_string()),
        _ => value.to_string(),
    }
}

pub fn join_predicate_references_table(
    predicates: &[Predicate],
    left_table_name: &str,
    right_table_name: &str,
    left_side: bool,
) -> bool {
    predicates.iter().any(|predicate| {
        match predicate.column.rsplit_once('.') {
            Some((table_name, _)) if left_side => table_name.eq_ignore_ascii_case(left_table_name),
            Some((table_name, _)) => table_name.eq_ignore_ascii_case(right_table_name),
            None => true,
        }
    })
}

pub fn storage_predicates_to_sql(predicates: &[RowPredicate]) -> Vec<Predicate> {
    predicates
        .iter()
        .map(|predicate| Predicate {
            column: predicate.column.clone(),
            operator: match predicate.operator {
                StoragePredicateOperator::Eq => SqlPredicateOperator::Eq,
                StoragePredicateOperator::NotEq => SqlPredicateOperator::NotEq,
                StoragePredicateOperator::Lt => SqlPredicateOperator::Lt,
                StoragePredicateOperator::Lte => SqlPredicateOperator::Lte,
                StoragePredicateOperator::Gt => SqlPredicateOperator::Gt,
                StoragePredicateOperator::Gte => SqlPredicateOperator::Gte,
                StoragePredicateOperator::Like => SqlPredicateOperator::Like,
                StoragePredicateOperator::NotLike => SqlPredicateOperator::NotLike,
                StoragePredicateOperator::IsNull => SqlPredicateOperator::IsNull,
                StoragePredicateOperator::IsNotNull => SqlPredicateOperator::IsNotNull,
            },
            value: predicate.value.clone(),
        })
        .collect()
}

pub fn joined_columns(
    left_table_name: &str,
    left_columns: &[ColumnCatalog],
    right_table_name: &str,
    right_columns: &[ColumnCatalog],
) -> Vec<ColumnCatalog> {
    left_columns
        .iter()
        .map(|column| qualified_column_catalog(left_table_name, column))
        .chain(
            right_columns
                .iter()
                .map(|column| qualified_column_catalog(right_table_name, column)),
        )
        .collect()
}

pub fn qualified_column_catalog(table_name: &str, column: &ColumnCatalog) -> ColumnCatalog {
    let mut qualified = column.clone();
    qualified.name = format!("{}.{}", table_name, column.name);
    qualified
}

pub fn resolve_join_column_index(
    columns: &[ColumnCatalog],
    expected_table_name: &str,
    column_reference: &str,
) -> Result<usize, ProtocolError> {
    if let Some((table_name, column_name)) = column_reference.rsplit_once('.') {
        if !table_name.eq_ignore_ascii_case(expected_table_name) {
            return Err(map_catalog_error(CatalogError::ColumnNotFound(
                column_reference.to_string(),
            )));
        }
        return resolve_column_index(columns, column_name);
    }
    resolve_column_index(columns, column_reference)
}

pub fn resolve_projection(
    columns: &[ColumnCatalog],
    selected_columns: &[String],
) -> Result<Vec<usize>, ProtocolError> {
    if selected_columns.is_empty() {
        return Ok((0..columns.len()).collect());
    }

    selected_columns
        .iter()
        .map(|selected_column| resolve_column_index(columns, selected_column))
        .collect()
}

pub fn resolve_column_index(columns: &[ColumnCatalog], selected_column: &str) -> Result<usize, ProtocolError> {
    if let Some(index) = columns
        .iter()
        .position(|column| column.name.eq_ignore_ascii_case(selected_column))
    {
        return Ok(index);
    }

    let (table_hint, column_hint) = selected_column
        .rsplit_once('.')
        .map(|(table, column)| (Some(table), column))
        .unwrap_or((None, selected_column));

    let matches = columns
        .iter()
        .enumerate()
        .filter(|(_, column)| {
            if let Some((table, suffix)) = column.name.rsplit_once('.') {
                if !suffix.eq_ignore_ascii_case(column_hint) {
                    return false;
                }
                return table_hint
                    .map(|hint| table.eq_ignore_ascii_case(hint))
                    .unwrap_or(true);
            }
            column.name.eq_ignore_ascii_case(column_hint)
        })
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [index] => return Ok(*index),
        [] => {}
        _ => {
            return Err(ProtocolError::new(
                1052,
                SQLSTATE_UNKNOWN_COLUMN,
                format!("Column '{}' in field list is ambiguous", selected_column),
            ));
        }
    }

    Err(map_catalog_error(CatalogError::ColumnNotFound(
        selected_column.to_string(),
    )))
}

pub fn projection_base_names(selected_columns: &[SelectProjection]) -> Vec<String> {
    selected_columns
        .iter()
        .map(|projection| projection.name.clone())
        .collect()
}

pub fn covering_required_columns(
    selected_columns: &[SelectProjection],
    order_by: &[OrderBy],
    predicates: &[Predicate],
) -> Vec<String> {
    if selected_columns.is_empty() {
        return Vec::new();
    }

    dedupe_column_names(
        projection_base_names(selected_columns)
            .into_iter()
            .chain(predicates.iter().map(|predicate| predicate.column.clone()))
            .chain(order_by.iter().map(|order| order.column.clone()))
            .collect(),
    )
}

pub fn aggregate_required_columns(
    aggregates: &[SelectAggregateItem],
    predicates: &[Predicate],
    order_by: &[OrderBy],
) -> Vec<String> {
    dedupe_column_names(
        aggregates
            .iter()
            .filter_map(|aggregate| match &aggregate.aggregate {
                SelectAggregate::CountColumn(column_name)
                | SelectAggregate::Min(column_name)
                | SelectAggregate::Max(column_name)
                | SelectAggregate::Sum(column_name)
                | SelectAggregate::Avg(column_name) => Some(column_name.clone()),
                SelectAggregate::CountAll => None,
            })
            .chain(predicates.iter().map(|predicate| predicate.column.clone()))
            .chain(order_by.iter().map(|order| order.column.clone()))
            .collect(),
    )
}

pub fn dedupe_column_names(columns: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    columns
        .into_iter()
        .filter(|column| seen.insert(column.to_ascii_lowercase()))
        .collect()
}

pub enum SelectResultItem<'a> {
    Projection {
        position: usize,
        column_index: usize,
        projection: &'a SelectProjection,
    },
    Aggregate {
        position: usize,
        aggregate_index: usize,
        aggregate: &'a SelectAggregateItem,
    },
}

pub fn ordered_select_result_items<'a>(
    columns: &[ColumnCatalog],
    selected_columns: &'a [SelectProjection],
    aggregates: &'a [SelectAggregateItem],
) -> Result<Vec<SelectResultItem<'a>>, ProtocolError> {
    let selected_projection_names = projection_base_names(selected_columns);
    let selected_projection = resolve_projection(columns, &selected_projection_names)?;
    let mut items = selected_projection
        .iter()
        .zip(selected_columns.iter())
        .map(|(index, projection)| SelectResultItem::Projection {
            position: projection.position,
            column_index: *index,
            projection,
        })
        .chain(
            aggregates
                .iter()
                .enumerate()
                .map(|(aggregate_index, aggregate)| SelectResultItem::Aggregate {
                    position: aggregate.position,
                    aggregate_index,
                    aggregate,
                }),
        )
        .collect::<Vec<_>>();
    items.sort_by_key(|item| match item {
        SelectResultItem::Projection { position, .. }
        | SelectResultItem::Aggregate { position, .. } => *position,
    });
    Ok(items)
}

pub fn validate_select_aggregate_shape(
    selected_columns: &[SelectProjection],
    aggregates: &[SelectAggregateItem],
    group_by: &[String],
    having: &[Predicate],
) -> Result<(), ProtocolError> {
    if !having.is_empty() && group_by.is_empty() && aggregates.is_empty() {
        return Err(ProtocolError::new(
            1235,
            SQLSTATE_NOT_SUPPORTED,
            "HAVING currently requires GROUP BY or aggregate functions",
        ));
    }

    if !aggregates.is_empty() && group_by.is_empty() && !selected_columns.is_empty() {
        return Err(ProtocolError::new(
            1140,
            SQLSTATE_GROUP_BY_ERROR,
            "Mixing aggregate and non-aggregate columns without GROUP BY is not supported",
        ));
    }

    if group_by.is_empty() {
        return Ok(());
    }

    if aggregates.is_empty() && selected_columns.is_empty() {
        return Err(ProtocolError::new(
            1055,
            SQLSTATE_GROUP_BY_ERROR,
            "GROUP BY queries require explicit selected columns or aggregate functions",
        ));
    }

    Ok(())
}

pub fn validate_grouped_projection(
    columns: &[ColumnCatalog],
    selected_columns: &[SelectProjection],
    aggregates: &[SelectAggregateItem],
    group_by: &[String],
    having: &[Predicate],
) -> Result<(), ProtocolError> {
    validate_select_aggregate_shape(selected_columns, aggregates, group_by, having)?;
    resolve_projection(columns, group_by)?;

    for selected_column in selected_columns {
        if !group_by
            .iter()
            .any(|group_column| group_column.eq_ignore_ascii_case(&selected_column.name))
        {
            return Err(ProtocolError::new(
                1055,
                SQLSTATE_GROUP_BY_ERROR,
                format!(
                    "SELECT list column '{}' must appear in GROUP BY or be used in an aggregate function",
                    selected_column.name
                ),
            ));
        }
    }

    Ok(())
}

pub fn group_table_resultset(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    rows: &[Row],
    selected_columns: &[SelectProjection],
    aggregates: &[SelectAggregateItem],
    group_by: &[String],
    having: &[Predicate],
    order_by: &[OrderBy],
    limit: Option<usize>,
) -> Result<TextResultset, ProtocolError> {
    let owned_rows = rows.iter().map(|row| row.values.clone()).collect::<Vec<_>>();
    group_text_resultset(
        schema,
        table_name,
        columns,
        &owned_rows,
        selected_columns,
        aggregates,
        group_by,
        having,
        order_by,
        limit,
    )
}

pub fn group_text_resultset(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    rows: &[Vec<String>],
    selected_columns: &[SelectProjection],
    aggregates: &[SelectAggregateItem],
    group_by: &[String],
    having: &[Predicate],
    order_by: &[OrderBy],
    limit: Option<usize>,
) -> Result<TextResultset, ProtocolError> {
    validate_grouped_projection(columns, selected_columns, aggregates, group_by, having)?;
    let group_projection = resolve_projection(columns, group_by)?;
    let ordered_items = ordered_select_result_items(columns, selected_columns, aggregates)?;
    let mut grouped_rows: BTreeMap<Vec<String>, Vec<&[String]>> = BTreeMap::new();

    for row in rows {
        let key = group_projection
            .iter()
            .map(|index| row.get(*index).cloned().unwrap_or_default())
            .collect::<Vec<_>>();
        grouped_rows.entry(key).or_default().push(row.as_slice());
    }

    let result_catalogs = grouped_result_catalogs(columns, selected_columns, aggregates)?;
    let result_columns =
        grouped_result_columns(schema, table_name, columns, selected_columns, aggregates)?;
    let mut result_rows = Vec::with_capacity(grouped_rows.len());

    for rows_in_group in grouped_rows.values() {
        let sample_row = rows_in_group[0];
        let aggregate_values = evaluate_aggregates(columns, rows_in_group.as_slice(), aggregates)?;
        let mut result_row = Vec::with_capacity(ordered_items.len());
        for item in &ordered_items {
            match item {
                SelectResultItem::Projection { column_index, .. } => {
                    result_row.push(sample_row.get(*column_index).cloned().unwrap_or_default());
                }
                SelectResultItem::Aggregate { aggregate_index, .. } => {
                    result_row.push(
                        aggregate_values
                            .get(*aggregate_index)
                            .cloned()
                            .flatten()
                            .unwrap_or_default(),
                    );
                }
            }
        }
        result_rows.push(result_row);
    }

    result_rows = filter_text_rows_by_predicates(
        &result_catalogs,
        &result_rows,
        &rewrite_having_aliases(having, selected_columns, aggregates),
    )?;
    let rewritten_order_by = rewrite_order_by_aliases(order_by, selected_columns, aggregates);
    sort_text_rows(&result_catalogs, &mut result_rows, &rewritten_order_by)?;
    apply_limit(&mut result_rows, limit);

    Ok(TextResultset {
        columns: result_columns,
        rows: result_rows
            .into_iter()
            .map(|row| row.into_iter().map(Some).collect())
            .collect(),
    })
}

pub fn grouped_result_columns(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    selected_columns: &[SelectProjection],
    aggregates: &[SelectAggregateItem],
) -> Result<Vec<ColumnDefinition>, ProtocolError> {
    ordered_select_result_items(columns, selected_columns, aggregates)?
        .into_iter()
        .map(|item| match item {
            SelectResultItem::Projection {
                column_index,
                projection,
                ..
            } => {
                let mut column = column_to_result_column(schema, table_name, &columns[column_index]);
                if let Some(alias) = projection.alias.as_ref() {
                    column.name = alias.clone();
                }
                Ok(column)
            }
            SelectResultItem::Aggregate { aggregate, .. } => {
                aggregate_result_column(schema, table_name, columns, aggregate)
            }
        })
        .collect()
}

pub fn grouped_result_catalogs(
    columns: &[ColumnCatalog],
    selected_columns: &[SelectProjection],
    aggregates: &[SelectAggregateItem],
) -> Result<Vec<ColumnCatalog>, ProtocolError> {
    ordered_select_result_items(columns, selected_columns, aggregates)?
        .into_iter()
        .map(|item| match item {
            SelectResultItem::Projection {
                column_index,
                projection,
                ..
            } => {
                let mut column = columns[column_index].clone();
                if let Some(alias) = projection.alias.as_ref() {
                    column.name = alias.clone();
                }
                Ok(column)
            }
            SelectResultItem::Aggregate { aggregate, .. } => {
                // Use the original aggregate expression name (not alias) so HAVING/ORDER BY can
                // reference COUNT(*), SUM(col), etc. directly. Alias rewriting happens separately.
                aggregate_result_catalog_no_alias(columns, aggregate)
            }
        })
        .collect()
}

pub fn aggregate_table_resultset(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    rows: &[Row],
    aggregates: &[SelectAggregateItem],
    having: &[Predicate],
    order_by: &[OrderBy],
    limit: Option<usize>,
) -> Result<TextResultset, ProtocolError> {
    let owned_rows = rows.iter().map(|row| row.values.clone()).collect::<Vec<_>>();
    aggregate_text_resultset(
        schema,
        table_name,
        columns,
        &owned_rows,
        aggregates,
        having,
        order_by,
        limit,
    )
}

pub fn try_index_single_aggregate_resultset(
    state: &ServerState,
    session: &SessionState,
    schema: &str,
    table_name: &str,
    predicates: &[RowPredicate],
    aggregates: &[SelectAggregateItem],
    having: &[Predicate],
    order_by: &[OrderBy],
    limit: Option<usize>,
) -> Result<Option<TextResultset>, ProtocolError> {
    if aggregates.len() != 1 {
        return Ok(None);
    }

    let columns = state.read_catalog(session, |catalog| {
        catalog
            .get_table(schema, table_name)
            .map(|table| table.columns)
            .map_err(map_catalog_error)
    })?;
    let aggregate_value = match &aggregates[0].aggregate {
        SelectAggregate::Min(column_name) => state.read_catalog(session, |catalog| {
            catalog
                .index_min_max(schema, table_name, predicates, column_name, true)
                .map(|result| result.and_then(|result| result.value))
                .map_err(map_catalog_error)
        })?,
        SelectAggregate::Max(column_name) => state.read_catalog(session, |catalog| {
            catalog
                .index_min_max(schema, table_name, predicates, column_name, false)
                .map(|result| result.and_then(|result| result.value))
                .map_err(map_catalog_error)
        })?,
        SelectAggregate::CountAll => state.read_catalog(session, |catalog| {
            catalog
                .index_count(schema, table_name, predicates, None)
                .map(|result| result.map(|result| result.count.to_string()))
                .map_err(map_catalog_error)
        })?,
        SelectAggregate::CountColumn(column_name) => state.read_catalog(session, |catalog| {
            catalog
                .index_count(schema, table_name, predicates, Some(column_name))
                .map(|result| result.map(|result| result.count.to_string()))
                .map_err(map_catalog_error)
        })?,
        _ => None,
    };
    let Some(aggregate_value) = aggregate_value else {
        return Ok(None);
    };

    let result_catalogs = aggregate_result_catalogs(&columns, aggregates)?;
    let result_columns = aggregate_result_columns(schema, table_name, &columns, aggregates)?;
    let rewritten_having = rewrite_having_aliases(having, &[], aggregates);
    let rewritten_order_by = rewrite_order_by_aliases(order_by, &[], aggregates);
    resolve_order_by(&result_catalogs, &rewritten_order_by)?;

    let mut result_rows = vec![vec![Some(aggregate_value)]];
    result_rows = filter_optional_text_rows_by_predicates(&result_catalogs, &result_rows, &rewritten_having)?;
    apply_limit(&mut result_rows, limit);

    Ok(Some(TextResultset {
        columns: result_columns,
        rows: result_rows,
    }))
}

pub fn aggregate_text_resultset(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    rows: &[Vec<String>],
    aggregates: &[SelectAggregateItem],
    having: &[Predicate],
    order_by: &[OrderBy],
    limit: Option<usize>,
) -> Result<TextResultset, ProtocolError> {
    let row_refs = rows.iter().map(|row| row.as_slice()).collect::<Vec<_>>();
    let result_catalogs = aggregate_result_catalogs(columns, aggregates)?;
    let result_columns = aggregate_result_columns(schema, table_name, columns, aggregates)?;
    let rewritten_having = rewrite_having_aliases(having, &[], aggregates);
    let rewritten_order_by = rewrite_order_by_aliases(order_by, &[], aggregates);
    resolve_order_by(&result_catalogs, &rewritten_order_by)?;

    let mut result_rows = vec![evaluate_aggregates(columns, row_refs.as_slice(), aggregates)?];
    result_rows = filter_optional_text_rows_by_predicates(&result_catalogs, &result_rows, &rewritten_having)?;
    apply_limit(&mut result_rows, limit);

    Ok(TextResultset {
        columns: result_columns,
        rows: result_rows,
    })
}

pub fn aggregate_result_columns(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    aggregates: &[SelectAggregateItem],
) -> Result<Vec<ColumnDefinition>, ProtocolError> {
    aggregates
        .iter()
        .map(|aggregate| aggregate_result_column(schema, table_name, columns, aggregate))
        .collect()
}

pub fn aggregate_result_catalogs(
    columns: &[ColumnCatalog],
    aggregates: &[SelectAggregateItem],
) -> Result<Vec<ColumnCatalog>, ProtocolError> {
    aggregates
        .iter()
        .map(|aggregate| aggregate_result_catalog_no_alias(columns, aggregate))
        .collect()
}

pub fn aggregate_result_column(
    schema: &str,
    table_name: &str,
    columns: &[ColumnCatalog],
    aggregate: &SelectAggregateItem,
) -> Result<ColumnDefinition, ProtocolError> {
    let mut result = match &aggregate.aggregate {
        SelectAggregate::CountAll => Ok(ColumnDefinition::int64(schema, table_name, "COUNT(*)")),
        SelectAggregate::CountColumn(column_name) => {
            resolve_projection(columns, &[column_name.clone()])?;
            Ok(ColumnDefinition::int64(
                schema,
                table_name,
                format!("COUNT({column_name})"),
            ))
        }
        SelectAggregate::Min(column_name) => {
            let column = resolve_aggregate_column(columns, column_name)?;
            let mut result = column_to_result_column(schema, table_name, column);
            result.name = format!("MIN({column_name})");
            Ok(result)
        }
        SelectAggregate::Max(column_name) => {
            let column = resolve_aggregate_column(columns, column_name)?;
            let mut result = column_to_result_column(schema, table_name, column);
            result.name = format!("MAX({column_name})");
            Ok(result)
        }
        SelectAggregate::Sum(column_name) => {
            resolve_numeric_aggregate_column(columns, column_name, "SUM")?;
            Ok(ColumnDefinition::decimal(
                schema,
                table_name,
                format!("SUM({column_name})"),
            ))
        }
        SelectAggregate::Avg(column_name) => {
            resolve_numeric_aggregate_column(columns, column_name, "AVG")?;
            Ok(ColumnDefinition::decimal(
                schema,
                table_name,
                format!("AVG({column_name})"),
            ))
        }
    }?;
    if let Some(alias) = aggregate.alias.as_ref() {
        result.name = alias.clone();
    }
    Ok(result)
}

/// Like `aggregate_result_catalog` but does NOT apply the SELECT alias.
/// Used for HAVING/ORDER BY column resolution so the original expression (e.g., COUNT(*)) is the lookup key.
pub fn aggregate_result_catalog_no_alias(
    columns: &[ColumnCatalog],
    aggregate: &SelectAggregateItem,
) -> Result<ColumnCatalog, ProtocolError> {
    match &aggregate.aggregate {
        SelectAggregate::CountAll => Ok(ColumnCatalog {
            name: "COUNT(*)".to_string(),
            data_type: "BIGINT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        }),
        SelectAggregate::CountColumn(column_name) => {
            resolve_projection(columns, &[column_name.clone()])?;
            Ok(ColumnCatalog {
                name: format!("COUNT({column_name})"),
                data_type: "BIGINT".to_string(),
                nullable: false,
                default_value: None,
                auto_increment: false,
            })
        }
        SelectAggregate::Min(column_name) => {
            let column = resolve_aggregate_column(columns, column_name)?;
            Ok(ColumnCatalog {
                name: format!("MIN({column_name})"),
                data_type: column.data_type.clone(),
                nullable: true,
                default_value: None,
                auto_increment: false,
            })
        }
        SelectAggregate::Max(column_name) => {
            let column = resolve_aggregate_column(columns, column_name)?;
            Ok(ColumnCatalog {
                name: format!("MAX({column_name})"),
                data_type: column.data_type.clone(),
                nullable: true,
                default_value: None,
                auto_increment: false,
            })
        }
        SelectAggregate::Sum(column_name) => {
            resolve_numeric_aggregate_column(columns, column_name, "SUM")?;
            Ok(ColumnCatalog {
                name: format!("SUM({column_name})"),
                data_type: "DECIMAL".to_string(),
                nullable: true,
                default_value: None,
                auto_increment: false,
            })
        }
        SelectAggregate::Avg(column_name) => {
            resolve_numeric_aggregate_column(columns, column_name, "AVG")?;
            Ok(ColumnCatalog {
                name: format!("AVG({column_name})"),
                data_type: "DECIMAL".to_string(),
                nullable: true,
                default_value: None,
                auto_increment: false,
            })
        }
    }
}

pub fn aggregate_result_catalog(
    columns: &[ColumnCatalog],
    aggregate: &SelectAggregateItem,
) -> Result<ColumnCatalog, ProtocolError> {
    let mut result = match &aggregate.aggregate {
        SelectAggregate::CountAll => Ok(ColumnCatalog {
            name: "COUNT(*)".to_string(),
            data_type: "BIGINT".to_string(),
            nullable: false,
            default_value: None,
            auto_increment: false,
        }),
        SelectAggregate::CountColumn(column_name) => {
            resolve_projection(columns, &[column_name.clone()])?;
            Ok(ColumnCatalog {
                name: format!("COUNT({column_name})"),
                data_type: "BIGINT".to_string(),
                nullable: false,
            default_value: None,
            auto_increment: false,
            })
        }
        SelectAggregate::Min(column_name) => {
            let column = resolve_aggregate_column(columns, column_name)?;
            Ok(ColumnCatalog {
                name: format!("MIN({column_name})"),
                data_type: column.data_type.clone(),
                nullable: true,
            default_value: None,
            auto_increment: false,
            })
        }
        SelectAggregate::Max(column_name) => {
            let column = resolve_aggregate_column(columns, column_name)?;
            Ok(ColumnCatalog {
                name: format!("MAX({column_name})"),
                data_type: column.data_type.clone(),
                nullable: true,
            default_value: None,
            auto_increment: false,
            })
        }
        SelectAggregate::Sum(column_name) => {
            resolve_numeric_aggregate_column(columns, column_name, "SUM")?;
            Ok(ColumnCatalog {
                name: format!("SUM({column_name})"),
                data_type: "DECIMAL".to_string(),
                nullable: true,
            default_value: None,
            auto_increment: false,
            })
        }
        SelectAggregate::Avg(column_name) => {
            resolve_numeric_aggregate_column(columns, column_name, "AVG")?;
            Ok(ColumnCatalog {
                name: format!("AVG({column_name})"),
                data_type: "DECIMAL".to_string(),
                nullable: true,
            default_value: None,
            auto_increment: false,
            })
        }
    }?;
    if let Some(alias) = aggregate.alias.as_ref() {
        result.name = alias.clone();
    }
    Ok(result)
}

pub fn evaluate_aggregates(
    columns: &[ColumnCatalog],
    rows: &[&[String]],
    aggregates: &[SelectAggregateItem],
) -> Result<Vec<Option<String>>, ProtocolError> {
    aggregates
        .iter()
        .map(|aggregate| evaluate_aggregate(columns, rows.iter().copied(), &aggregate.aggregate))
        .collect()
}

pub fn resolve_aggregate_column<'a>(
    columns: &'a [ColumnCatalog],
    column_name: &str,
) -> Result<&'a ColumnCatalog, ProtocolError> {
    columns
        .iter()
        .find(|column| column.name.eq_ignore_ascii_case(column_name))
        .ok_or_else(|| map_catalog_error(CatalogError::ColumnNotFound(column_name.to_string())))
}

pub fn resolve_numeric_aggregate_column<'a>(
    columns: &'a [ColumnCatalog],
    column_name: &str,
    function_name: &str,
) -> Result<&'a ColumnCatalog, ProtocolError> {
    let column = resolve_aggregate_column(columns, column_name)?;
    if is_numeric_data_type(&column.data_type) {
        return Ok(column);
    }

    Err(non_numeric_aggregate_error(
        function_name,
        column_name,
        &column.data_type,
    ))
}

pub fn evaluate_aggregate<'a>(
    columns: &[ColumnCatalog],
    rows: impl IntoIterator<Item = &'a [String]>,
    aggregate: &SelectAggregate,
) -> Result<Option<String>, ProtocolError> {
    match aggregate {
        SelectAggregate::CountAll => Ok(Some(rows.into_iter().count().to_string())),
        SelectAggregate::CountColumn(column_name) => {
            let column_index = resolve_projection(columns, &[column_name.clone()])?[0];
            Ok(Some(
                rows.into_iter()
                    .filter(|row| {
                        row.get(column_index)
                            .map(|value| value != fydb_storage::NULL_SENTINEL)
                            .unwrap_or(false)
                    })
                    .count()
                    .to_string(),
            ))
        }
        SelectAggregate::Min(column_name) => evaluate_min_max(columns, rows, column_name, true),
        SelectAggregate::Max(column_name) => evaluate_min_max(columns, rows, column_name, false),
        SelectAggregate::Sum(column_name) => evaluate_sum(columns, rows, column_name),
        SelectAggregate::Avg(column_name) => evaluate_avg(columns, rows, column_name),
    }
}

pub fn evaluate_sum<'a>(
    columns: &[ColumnCatalog],
    rows: impl IntoIterator<Item = &'a [String]>,
    column_name: &str,
) -> Result<Option<String>, ProtocolError> {
    let column = resolve_numeric_aggregate_column(columns, column_name, "SUM")?;
    let col_base = column.data_type.split('(').next().unwrap_or(&column.data_type).trim().to_ascii_uppercase();
    let is_decimal = matches!(col_base.as_str(), "DECIMAL" | "NUMERIC" | "NUMBER");
    let is_real_float = matches!(col_base.as_str(), "FLOAT" | "DOUBLE" | "REAL");
    let column_index = resolve_projection(columns, &[column_name.to_string()])?[0];
    if is_decimal {
        let scale = parse_decimal_scale(&column.data_type);
        let mut sum = 0_i128;
        let mut count = 0usize;
        for row in rows {
            let Some(value) = row.get(column_index) else { continue; };
            if value == fydb_storage::NULL_SENTINEL { continue; }
            if let Some(v) = decimal_str_to_scaled(value, scale) { sum += v; count += 1; }
        }
        if count == 0 { return Ok(None); }
        return Ok(Some(format_scaled_decimal(sum, scale)));
    }
    if is_real_float {
        let mut sum = 0.0f64;
        let mut count = 0usize;
        for row in rows {
            let Some(value) = row.get(column_index) else { continue; };
            if value == fydb_storage::NULL_SENTINEL { continue; }
            if let Ok(v) = value.parse::<f64>() { sum += v; count += 1; }
        }
        if count == 0 { return Ok(None); }
        return Ok(Some(format_float_result(sum)));
    }
    let (sum, count) = evaluate_numeric_aggregate_values(columns, rows, column_name, "SUM")?;
    if count == 0 {
        return Ok(None);
    }
    Ok(Some(sum.to_string()))
}

pub fn evaluate_avg<'a>(
    columns: &[ColumnCatalog],
    rows: impl IntoIterator<Item = &'a [String]>,
    column_name: &str,
) -> Result<Option<String>, ProtocolError> {
    let column = resolve_numeric_aggregate_column(columns, column_name, "AVG")?;
    let col_base = column.data_type.split('(').next().unwrap_or(&column.data_type).trim().to_ascii_uppercase();
    let is_decimal = matches!(col_base.as_str(), "DECIMAL" | "NUMERIC" | "NUMBER");
    let is_real_float = matches!(col_base.as_str(), "FLOAT" | "DOUBLE" | "REAL");
    let column_index = resolve_projection(columns, &[column_name.to_string()])?[0];
    if is_decimal {
        let scale = parse_decimal_scale(&column.data_type);
        // For AVG, use extra precision during division
        let avg_scale = scale + 4;
        let mut sum = 0_i128;
        let mut count = 0usize;
        for row in rows {
            let Some(value) = row.get(column_index) else { continue; };
            if value == fydb_storage::NULL_SENTINEL { continue; }
            if let Some(v) = decimal_str_to_scaled(value, scale) { sum += v; count += 1; }
        }
        if count == 0 { return Ok(None); }
        // Scale up for additional precision (avg_scale - scale = 4 extra digits)
        let extra = 10_i128.pow((avg_scale - scale) as u32);
        let avg_scaled = (sum * extra) / (count as i128);
        return Ok(Some(format_scaled_decimal(avg_scaled, avg_scale)));
    }
    if is_real_float {
        let mut sum = 0.0f64;
        let mut count = 0usize;
        for row in rows {
            let Some(value) = row.get(column_index) else { continue; };
            if value == fydb_storage::NULL_SENTINEL { continue; }
            if let Ok(v) = value.parse::<f64>() { sum += v; count += 1; }
        }
        if count == 0 { return Ok(None); }
        return Ok(Some(format_float_result(sum / count as f64)));
    }
    let (sum, count) = evaluate_numeric_aggregate_values(columns, rows, column_name, "AVG")?;
    if count == 0 {
        return Ok(None);
    }
    Ok(Some(format_average_decimal(sum, count)))
}

/// Format a float result, trimming trailing zeros after the decimal point.
pub fn format_float_result(v: f64) -> String {
    if v.fract() == 0.0 {
        return format!("{}", v as i64);
    }
    let s = format!("{:.6}", v);
    let s = s.trim_end_matches('0');
    let s = s.trim_end_matches('.');
    s.to_string()
}

/// Parse the scale (number of decimal places) from a DECIMAL type spec.
/// e.g. "DECIMAL(20,10)" → 10, "DECIMAL(10)" → 0, "DECIMAL" → 0
fn parse_decimal_scale(data_type: &str) -> u32 {
    if let Some(start) = data_type.find('(') {
        if let Some(end) = data_type.find(')') {
            let inner = &data_type[start + 1..end];
            if let Some(comma) = inner.find(',') {
                return inner[comma + 1..].trim().parse::<u32>().unwrap_or(0);
            }
        }
    }
    0
}

/// Convert a decimal string to a scaled integer.
/// e.g. "123.45" with scale=4 → 1234500
fn decimal_str_to_scaled(s: &str, scale: u32) -> Option<i128> {
    let negative = s.starts_with('-');
    let s = s.trim_start_matches('-');
    let (integer_part, frac_part) = if let Some(dot) = s.find('.') {
        (&s[..dot], &s[dot + 1..])
    } else {
        (s, "")
    };
    let int_val: i128 = integer_part.parse().ok()?;
    let frac_len = frac_part.len() as u32;
    let frac_val: i128 = if frac_part.is_empty() {
        0
    } else {
        frac_part.parse().ok()?
    };
    let multiplier = 10_i128.pow(scale);
    let mut result = int_val * multiplier;
    if frac_len <= scale {
        result += frac_val * 10_i128.pow(scale - frac_len);
    } else {
        // Truncate excess fractional digits
        result += frac_val / 10_i128.pow(frac_len - scale);
    }
    Some(if negative { -result } else { result })
}

/// Format a scaled decimal integer back to a decimal string.
/// e.g. 1234500 with scale=4 → "123.45"
fn format_scaled_decimal(value: i128, scale: u32) -> String {
    if scale == 0 {
        return value.to_string();
    }
    let negative = value < 0;
    let abs_val = value.unsigned_abs();
    let divisor = 10_u128.pow(scale);
    let integer_part = abs_val / divisor;
    let frac_part = abs_val % divisor;
    let frac_str = format!("{:0>width$}", frac_part, width = scale as usize);
    let frac_str = frac_str.trim_end_matches('0');
    let prefix = if negative { "-" } else { "" };
    if frac_str.is_empty() {
        format!("{prefix}{integer_part}")
    } else {
        format!("{prefix}{integer_part}.{frac_str}")
    }
}

pub fn evaluate_numeric_aggregate_values<'a>(
    columns: &[ColumnCatalog],
    rows: impl IntoIterator<Item = &'a [String]>,
    column_name: &str,
    function_name: &str,
) -> Result<(i128, usize), ProtocolError> {
    let column = resolve_numeric_aggregate_column(columns, column_name, function_name)?;
    let column_index = resolve_projection(columns, &[column_name.to_string()])?[0];
    let mut sum = 0_i128;
    let mut count = 0_usize;

    for row in rows {
        let Some(value) = row.get(column_index) else {
            continue;
        };
        // Skip NULL values (NULL sentinel)
        if value == fydb_storage::NULL_SENTINEL {
            continue;
        }

        let parsed = parse_numeric_aggregate_value(
            function_name,
            column_name,
            &column.data_type,
            value,
        )?;
        sum = sum.checked_add(parsed).ok_or_else(|| {
            numeric_aggregate_overflow_error(function_name, column_name)
        })?;
        count += 1;
    }

    Ok((sum, count))
}

pub fn evaluate_min_max<'a>(
    columns: &[ColumnCatalog],
    rows: impl IntoIterator<Item = &'a [String]>,
    column_name: &str,
    min_mode: bool,
) -> Result<Option<String>, ProtocolError> {
    let column = resolve_aggregate_column(columns, column_name)?;
    let column_index = resolve_projection(columns, &[column_name.to_string()])?[0];
    let mut best: Option<String> = None;

    for row in rows {
        let Some(candidate) = row.get(column_index) else {
            continue;
        };
        if candidate == fydb_storage::NULL_SENTINEL {
            continue; // skip NULL values
        }

        let replace = best.as_ref().is_none_or(|current| {
            let ordering = compare_text_values(&column.data_type, candidate, current);
            if min_mode {
                ordering == CmpOrdering::Less
            } else {
                ordering == CmpOrdering::Greater
            }
        });
        if replace {
            best = Some(candidate.clone());
        }
    }

    Ok(best)
}

pub fn parse_numeric_aggregate_value(
    function_name: &str,
    column_name: &str,
    data_type: &str,
    value: &str,
) -> Result<i128, ProtocolError> {
    value.parse::<i128>().map_err(|_| {
        ProtocolError::new(
            1105,
            SQLSTATE_GENERAL_ERROR,
            format!(
                "{function_name}() encountered non-numeric value '{value}' in column '{column_name}' declared as {}",
                data_type.to_ascii_uppercase()
            ),
        )
    })
}

pub fn format_average_decimal(sum: i128, count: usize) -> String {
    let divisor = count as i128;
    let negative = sum.is_negative();
    let abs_sum = sum.abs();
    let integer_part = abs_sum / divisor;
    let mut remainder = abs_sum % divisor;
    let mut result = integer_part.to_string();

    if remainder != 0 {
        let mut fraction = String::with_capacity(6);
        for _ in 0..6 {
            remainder *= 10;
            let digit = (remainder / divisor) as u32;
            fraction.push(char::from_digit(digit, 10).unwrap_or('0'));
            remainder %= divisor;
            if remainder == 0 {
                break;
            }
        }
        while fraction.ends_with('0') {
            fraction.pop();
        }
        if !fraction.is_empty() {
            result.push('.');
            result.push_str(&fraction);
        }
    }

    if negative {
        format!("-{result}")
    } else {
        result
    }
}

pub fn is_numeric_data_type(data_type: &str) -> bool {
    // Strip length modifiers like DECIMAL(10,2) -> DECIMAL
    let base = data_type.split('(').next().unwrap_or(data_type).trim();
    matches!(
        base.to_ascii_uppercase().as_str(),
        "INT" | "INTEGER" | "BIGINT" | "TINYINT" | "SMALLINT" | "MEDIUMINT"
        | "DECIMAL" | "NUMERIC" | "FLOAT" | "DOUBLE" | "REAL" | "NUMBER"
    )
}

pub fn non_numeric_aggregate_error(
    function_name: &str,
    column_name: &str,
    data_type: &str,
) -> ProtocolError {
    ProtocolError::new(
        1105,
        SQLSTATE_GENERAL_ERROR,
        format!(
            "{function_name}() requires INT or BIGINT column, got '{}' for '{}'",
            data_type.to_ascii_uppercase(),
            column_name
        ),
    )
}

pub fn numeric_aggregate_overflow_error(function_name: &str, column_name: &str) -> ProtocolError {
    ProtocolError::new(
        1690,
        SQLSTATE_NUMERIC_VALUE_OUT_OF_RANGE,
        format!("{function_name}() overflow while aggregating column '{column_name}'"),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedOrderBy {
    index: usize,
    data_type: String,
    descending: bool,
}

pub fn sort_table_rows(
    columns: &[ColumnCatalog],
    rows: &mut [Row],
    order_by: &[OrderBy],
) -> Result<(), ProtocolError> {
    let resolved = resolve_order_by(columns, order_by)?;
    if resolved.is_empty() {
        return Ok(());
    }

    rows.sort_by(|left, right| compare_ordered_values(&left.values, &right.values, &resolved));
    Ok(())
}

pub fn sort_text_rows(
    columns: &[ColumnCatalog],
    rows: &mut [Vec<String>],
    order_by: &[OrderBy],
) -> Result<(), ProtocolError> {
    let resolved = resolve_order_by(columns, order_by)?;
    if resolved.is_empty() {
        return Ok(());
    }

    rows.sort_by(|left, right| compare_ordered_values(left, right, &resolved));
    Ok(())
}

pub fn sort_optional_text_rows(
    columns: &[ColumnCatalog],
    rows: &mut [Vec<Option<String>>],
    order_by: &[OrderBy],
) -> Result<(), ProtocolError> {
    let resolved = resolve_order_by(columns, order_by)?;
    if resolved.is_empty() {
        return Ok(());
    }

    rows.sort_by(|left, right| compare_optional_ordered_values(left, right, &resolved));
    Ok(())
}

pub fn resolve_order_by(
    columns: &[ColumnCatalog],
    order_by: &[OrderBy],
) -> Result<Vec<ResolvedOrderBy>, ProtocolError> {
    order_by
        .iter()
        .map(|order_by| {
            let index = resolve_column_index(columns, &order_by.column)?;
            Ok(ResolvedOrderBy {
                index,
                data_type: columns[index].data_type.clone(),
                descending: order_by.descending,
            })
        })
        .collect()
}

pub fn compare_ordered_values(
    left: &[String],
    right: &[String],
    order_by: &[ResolvedOrderBy],
) -> CmpOrdering {
    for order in order_by {
        let ordering = left
            .get(order.index)
            .zip(right.get(order.index))
            .map_or(CmpOrdering::Equal, |(left, right)| {
                compare_text_values(&order.data_type, left, right)
            });
        let ordering = if order.descending {
            ordering.reverse()
        } else {
            ordering
        };
        if ordering != CmpOrdering::Equal {
            return ordering;
        }
    }
    CmpOrdering::Equal
}

pub fn compare_optional_ordered_values(
    left: &[Option<String>],
    right: &[Option<String>],
    order_by: &[ResolvedOrderBy],
) -> CmpOrdering {
    for order in order_by {
        let ordering = match (
            left.get(order.index).and_then(|value| value.as_deref()),
            right.get(order.index).and_then(|value| value.as_deref()),
        ) {
            (Some(left), Some(right)) => compare_text_values(&order.data_type, left, right),
            (None, Some(_)) => CmpOrdering::Less,
            (Some(_), None) => CmpOrdering::Greater,
            (None, None) => CmpOrdering::Equal,
        };
        let ordering = if order.descending {
            ordering.reverse()
        } else {
            ordering
        };
        if ordering != CmpOrdering::Equal {
            return ordering;
        }
    }
    CmpOrdering::Equal
}

pub fn apply_limit<T>(rows: &mut Vec<T>, limit: Option<usize>) {
    if let Some(limit) = limit {
        rows.truncate(limit);
    }
}

pub fn rewrite_order_by_aliases(
    order_by: &[OrderBy],
    selected_columns: &[SelectProjection],
    aggregates: &[SelectAggregateItem],
) -> Vec<OrderBy> {
    order_by
        .iter()
        .map(|order| OrderBy {
            column: resolve_select_alias(&order.column, selected_columns, aggregates)
                .unwrap_or_else(|| order.column.clone()),
            descending: order.descending,
        })
        .collect()
}

/// Rewrite HAVING predicate columns: replace aggregate aliases with their expression names
/// so they can be resolved in grouped_result_catalogs (which uses expression names as keys).
pub fn rewrite_having_aliases(
    having: &[Predicate],
    selected_columns: &[SelectProjection],
    aggregates: &[SelectAggregateItem],
) -> Vec<Predicate> {
    having.iter().map(|pred| {
        let resolved = resolve_select_alias(&pred.column, selected_columns, aggregates)
            .unwrap_or_else(|| pred.column.clone());
        Predicate { column: resolved, ..pred.clone() }
    }).collect()
}

pub fn rewrite_group_by_aliases(
    group_by: &[String],
    selected_columns: &[SelectProjection],
) -> Vec<String> {
    group_by
        .iter()
        .map(|column| {
            selected_columns
                .iter()
                .find(|projection| {
                    projection
                        .alias
                        .as_ref()
                        .is_some_and(|alias| alias.eq_ignore_ascii_case(column))
                })
                .map(|projection| projection.name.clone())
                .unwrap_or_else(|| column.clone())
        })
        .collect()
}

pub fn resolve_select_alias(
    value: &str,
    selected_columns: &[SelectProjection],
    aggregates: &[SelectAggregateItem],
) -> Option<String> {
    if let Some(projection) = selected_columns.iter().find(|projection| {
        projection
            .alias
            .as_ref()
            .is_some_and(|alias| alias.eq_ignore_ascii_case(value))
    }) {
        return Some(projection.name.clone());
    }

    aggregates.iter().find_map(|aggregate| {
        aggregate.alias.as_ref().and_then(|alias| {
            if alias.eq_ignore_ascii_case(value) {
                Some(select_aggregate_name(&aggregate.aggregate))
            } else {
                None
            }
        })
    })
}

pub fn select_aggregate_name(aggregate: &SelectAggregate) -> String {
    match aggregate {
        SelectAggregate::CountAll => "COUNT(*)".to_string(),
        SelectAggregate::CountColumn(column_name) => format!("COUNT({column_name})"),
        SelectAggregate::Min(column_name) => format!("MIN({column_name})"),
        SelectAggregate::Max(column_name) => format!("MAX({column_name})"),
        SelectAggregate::Sum(column_name) => format!("SUM({column_name})"),
        SelectAggregate::Avg(column_name) => format!("AVG({column_name})"),
    }
}

