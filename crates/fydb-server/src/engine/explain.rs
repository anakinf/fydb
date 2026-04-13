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
use super::schema_views::system_schema_view;
use super::helpers::{resolve_object_name, map_catalog_error, predicates_to_storage};
use super::query::{
    resolve_projection, resolve_order_by, rewrite_group_by_aliases, rewrite_order_by_aliases,
    aggregate_required_columns, covering_required_columns, resolve_join_column_index,
    storage_predicates_to_sql, join_predicate_references_table,
};
use super::runtime_views::{filter_system_view_rows, filter_optional_text_rows_by_predicates};

pub fn explain_statement(
    state: &ServerState,
    session: &SessionState,
    statement: &MinimalStatement,
) -> Result<TextResultset, ProtocolError> {
    match statement {
        MinimalStatement::SelectAllFrom {
            selected_columns,
            aggregates,
            name,
            joins,
            predicates,
            group_by,
            having: _,
            order_by,
            ..
        } => {
            if !joins.is_empty() {
                if !aggregates.is_empty() || !group_by.is_empty() {
                    Err(ProtocolError::new(
                        1235,
                        SQLSTATE_NOT_SUPPORTED,
                        "FYDB EXPLAIN currently supports non-aggregate join SELECT only",
                    ))
                } else {
                    explain_join_access(
                        state,
                        session,
                        name,
                        &joins[0],
                        predicates,
                        order_by,
                    )
                }
            } else {
                explain_table_access(
                    state,
                    session,
                    "SIMPLE",
                    selected_columns,
                    aggregates,
                    name,
                    predicates,
                    &rewrite_group_by_aliases(group_by, selected_columns),
                    &rewrite_order_by_aliases(order_by, selected_columns, aggregates),
                )
            }
        }
        MinimalStatement::Update {
            name, predicates, ..
        } => explain_table_access(
            state,
            session,
            "UPDATE",
            &[],
            &[],
            name,
            predicates,
            &[],
            &[],
        ),
        MinimalStatement::DeleteFrom {
            name, predicates, ..
        } => {
            explain_table_access(
                state,
                session,
                "DELETE",
                &[],
                &[],
                name,
                predicates,
                &[],
                &[],
            )
        }
        _ => Err(ProtocolError::new(
            1235,
            SQLSTATE_NOT_SUPPORTED,
            "FYDB EXPLAIN currently supports SELECT/UPDATE/DELETE on single tables only",
        )),
    }
}

pub fn explain_table_access(
    state: &ServerState,
    session: &SessionState,
    select_type: &str,
    selected_columns: &[SelectProjection],
    aggregates: &[SelectAggregateItem],
    object_name: &ObjectName,
    predicates: &[Predicate],
    group_by: &[String],
    order_by: &[OrderBy],
) -> Result<TextResultset, ProtocolError> {
    let (schema, table_name) = resolve_object_name(session, object_name)?;

    if let Some(view) = system_schema_view(state, session, &schema, &table_name)? {
        resolve_projection(&view.columns, group_by)?;
        if group_by.is_empty() {
            resolve_order_by(&view.columns, order_by)?;
        }
        let filtered_rows = filter_system_view_rows(&view.columns, &view.rows, predicates)?;
        return Ok(TextResultset {
            columns: explain_result_columns(),
            rows: vec![vec![
                Some("1".to_string()),
                Some(select_type.to_string()),
                Some(view.name),
                Some("system".to_string()),
                None,
                None,
                None,
                None,
                Some(filtered_rows.len().to_string()),
                Some(explain_extra(&[
                    if predicates.is_empty() {
                        None
                    } else {
                        Some("Using where")
                    },
                    if group_by.is_empty() {
                        None
                    } else {
                        Some("Using temporary")
                    },
                    if order_by.is_empty() {
                        None
                    } else {
                        Some("Using filesort")
                    },
                ])),
            ]],
        });
    }

    let storage_predicates = predicates_to_storage(predicates);
    let required_columns = if group_by.is_empty() {
        if selected_columns.is_empty() && !aggregates.is_empty() {
            aggregate_required_columns(aggregates, predicates, order_by)
        } else {
            covering_required_columns(selected_columns, order_by, predicates)
        }
    } else {
        Vec::new()
    };
    let table_scan = state.read_catalog(session, |catalog| {
        catalog
            .scan_rows_with_predicates_and_required_columns(
                &schema,
                &table_name,
                &storage_predicates,
                &required_columns,
            )
            .map_err(map_catalog_error)
    })?;
    let possible_keys = explain_possible_keys(&table_scan.table.indexes, predicates);
    resolve_projection(&table_scan.table.columns, group_by)?;
    if group_by.is_empty() {
        resolve_order_by(&table_scan.table.columns, order_by)?;
    }
    let access_details = explain_access_details(
        &table_scan.table,
        &table_scan.access_path,
        table_scan.using_index_only,
        predicates,
        group_by,
        order_by,
    );

    Ok(TextResultset {
        columns: explain_result_columns(),
        rows: vec![vec![
            Some("1".to_string()),
            Some(select_type.to_string()),
            Some(table_name),
            Some(access_details.access_type),
            possible_keys,
            access_details.key_name,
            access_details.key_len.map(|value| value.to_string()),
            access_details.ref_value,
            access_details.used_key_parts.map(|value| value.to_string()),
            Some(table_scan.table.rows.len().to_string()),
            Some(access_details.extra),
        ]],
    })
}

pub fn explain_join_access(
    state: &ServerState,
    session: &SessionState,
    left_name: &ObjectName,
    join: &SelectJoin,
    predicates: &[Predicate],
    order_by: &[OrderBy],
) -> Result<TextResultset, ProtocolError> {
    let (left_schema, left_table_name) = resolve_object_name(session, left_name)?;
    let (right_schema, right_table_name) = resolve_object_name(session, &join.name)?;
    if system_schema_view(state, session, &left_schema, &left_table_name)?.is_some()
        || system_schema_view(state, session, &right_schema, &right_table_name)?.is_some()
    {
        return Err(ProtocolError::new(
            1235,
            SQLSTATE_NOT_SUPPORTED,
            "FYDB EXPLAIN currently supports user-table joins only",
        ));
    }

    let (left_table, right_table) = state.read_catalog(session, |catalog| {
        Ok((
            catalog
                .scan_rows_with_predicates(&left_schema, &left_table_name, &[])
                .map_err(map_catalog_error)?,
            catalog
                .scan_rows_with_predicates(&right_schema, &right_table_name, &[])
                .map_err(map_catalog_error)?,
        ))
    })?;
    let left_table = left_table.table;
    let right_table = right_table.table;
    let left_join_index =
        resolve_join_column_index(&left_table.columns, &left_table_name, &join.left_column)?;
    let right_join_index =
        resolve_join_column_index(&right_table.columns, &right_table_name, &join.right_column)?;

    let left_join_predicates = vec![RowPredicate {
        column: left_table.columns[left_join_index].name.clone(),
        operator: StoragePredicateOperator::Eq,
        value: "?".to_string(),
    }];
    let right_join_predicates = vec![RowPredicate {
        column: right_table.columns[right_join_index].name.clone(),
        operator: StoragePredicateOperator::Eq,
        value: "?".to_string(),
    }];
    let right_join_index_name =
        find_join_access_index(&right_table, &right_table.columns[right_join_index].name);
    let right_access_type = if right_join_index_name.is_some() {
        "ref"
    } else {
        "ALL"
    };
    let right_key_len = right_join_index_name
        .as_ref()
        .and_then(|index_name| explain_key_len(&right_table, index_name, 1));
    let right_ref_value = right_join_index_name.as_ref().map(|_| {
        format!(
            "{}.{}",
            right_table_name_for_ref(left_table_name.as_str()),
            left_table.columns[left_join_index].name
        )
    });

    Ok(TextResultset {
        columns: explain_result_columns(),
        rows: vec![
            vec![
                Some("1".to_string()),
                Some("SIMPLE".to_string()),
                Some(left_table_name.clone()),
                Some("ALL".to_string()),
                explain_possible_keys(&left_table.indexes, &storage_predicates_to_sql(&left_join_predicates)),
                None,
                None,
                None,
                None,
                Some(left_table.rows.len().to_string()),
                Some(explain_extra(&[
                    join_predicate_references_table(
                        predicates,
                        &left_table_name,
                        &right_table_name,
                        true,
                    )
                    .then_some("Using where"),
                    (!order_by.is_empty()).then_some("Using filesort"),
                ])),
            ],
            vec![
                Some("1".to_string()),
                Some("SIMPLE".to_string()),
                Some(right_table_name.clone()),
                Some(right_access_type.to_string()),
                explain_possible_keys(
                    &right_table.indexes,
                    &storage_predicates_to_sql(&right_join_predicates),
                ),
                right_join_index_name.clone(),
                right_key_len.map(|value| value.to_string()),
                right_ref_value,
                right_join_index_name.as_ref().map(|_| "1".to_string()),
                Some(right_table.rows.len().to_string()),
                Some(explain_extra(&[
                    if right_join_index_name.is_some() {
                        Some("Using index condition")
                    } else {
                        Some("Using join buffer")
                    },
                    join_predicate_references_table(
                        predicates,
                        &left_table_name,
                        &right_table_name,
                        false,
                    )
                    .then_some("Using where"),
                ])),
            ],
        ],
    })
}

pub fn find_join_access_index(table: &TableCatalog, join_column: &str) -> Option<String> {
    table
        .indexes
        .iter()
        .find(|index| {
            index.columns.first().is_some_and(|column| column.eq_ignore_ascii_case(join_column))
        })
        .map(|index| index.name.clone())
}

pub fn right_table_name_for_ref(name: &str) -> &str {
    name
}

pub fn explain_result_columns() -> Vec<ColumnDefinition> {
    vec![
        ColumnDefinition::int64("", "", "id"),
        ColumnDefinition::string("", "", "select_type"),
        ColumnDefinition::string("", "", "table"),
        ColumnDefinition::string("", "", "type"),
        ColumnDefinition::string("", "", "possible_keys"),
        ColumnDefinition::string("", "", "key"),
        ColumnDefinition::int64("", "", "key_len"),
        ColumnDefinition::string("", "", "ref"),
        ColumnDefinition::int64("", "", "used_key_parts"),
        ColumnDefinition::int64("", "", "rows"),
        ColumnDefinition::string("", "", "Extra"),
    ]
}

pub fn explain_possible_keys(indexes: &[IndexCatalog], predicates: &[Predicate]) -> Option<String> {
    let names = indexes
        .iter()
        .filter(|index| explain_index_prefix_len(&index.columns, predicates) > 0)
        .map(|index| index.name.clone())
        .collect::<Vec<_>>();
    if names.is_empty() {
        None
    } else {
        Some(names.join(","))
    }
}

pub struct ExplainAccessDetails {
    access_type: String,
    key_name: Option<String>,
    key_len: Option<u64>,
    ref_value: Option<String>,
    used_key_parts: Option<usize>,
    extra: String,
}

pub fn explain_access_details(
    table: &TableCatalog,
    access_path: &AccessPath,
    using_index_only: bool,
    predicates: &[Predicate],
    group_by: &[String],
    order_by: &[OrderBy],
) -> ExplainAccessDetails {
    let ordered_by_index =
        order_by_matches_access_path(&table.columns, &table.indexes, access_path, predicates, order_by)
            .unwrap_or(false);
    match access_path {
        AccessPath::FullScan => ExplainAccessDetails {
            access_type: "ALL".to_string(),
            key_name: None,
            key_len: None,
            ref_value: None,
            used_key_parts: None,
            extra: explain_extra(&[
                if predicates.is_empty() {
                    None
                } else {
                    Some("Using where")
                },
                if using_index_only { Some("Using index") } else { None },
                if group_by.is_empty() {
                    None
                } else {
                    Some("Using temporary")
                },
                if order_by.is_empty() || ordered_by_index {
                    None
                } else {
                    Some("Using filesort")
                },
            ]),
        },
        AccessPath::IndexLookup {
            index_name,
            used_key_parts,
        } => ExplainAccessDetails {
            access_type: "ref".to_string(),
            key_name: Some(index_name.clone()),
            key_len: explain_key_len(table, index_name, *used_key_parts),
            ref_value: explain_ref_value(table, index_name, *used_key_parts, predicates),
            used_key_parts: Some(*used_key_parts),
            extra: explain_extra(&[
                Some("Using index condition"),
                if using_index_only { Some("Using index") } else { None },
                if group_by.is_empty() {
                    None
                } else {
                    Some("Using temporary")
                },
                if order_by.is_empty() || ordered_by_index {
                    None
                } else {
                    Some("Using filesort")
                },
            ]),
        },
        AccessPath::IndexRangeScan {
            index_name,
            used_key_parts,
        } => ExplainAccessDetails {
            access_type: "range".to_string(),
            key_name: Some(index_name.clone()),
            key_len: explain_key_len(table, index_name, *used_key_parts),
            ref_value: explain_ref_value(table, index_name, *used_key_parts, predicates),
            used_key_parts: Some(*used_key_parts),
            extra: explain_extra(&[
                Some("Using where"),
                Some("Using index condition"),
                if using_index_only { Some("Using index") } else { None },
                if group_by.is_empty() {
                    None
                } else {
                    Some("Using temporary")
                },
                if order_by.is_empty() || ordered_by_index {
                    None
                } else {
                    Some("Using filesort")
                },
            ]),
        },
    }
}

pub fn order_by_matches_access_path(
    columns: &[ColumnCatalog],
    indexes: &[IndexCatalog],
    access_path: &AccessPath,
    predicates: &[Predicate],
    order_by: &[OrderBy],
) -> Result<bool, ProtocolError> {
    if order_by.is_empty() {
        return Ok(false);
    }
    if order_by
        .windows(2)
        .any(|window| window[0].descending != window[1].descending)
    {
        return Ok(false);
    }

    let (index_name, used_key_parts, range_scan) = match access_path {
        AccessPath::IndexLookup {
            index_name,
            used_key_parts,
        } => (index_name.as_str(), *used_key_parts, false),
        AccessPath::IndexRangeScan {
            index_name,
            used_key_parts,
        } => (index_name.as_str(), *used_key_parts, true),
        AccessPath::FullScan => return Ok(false),
    };
    let Some(index) = indexes
        .iter()
        .find(|index| index.name.eq_ignore_ascii_case(index_name))
    else {
        return Ok(false);
    };

    resolve_order_by(columns, order_by)?;
    let equality_prefix = explain_index_equality_prefix_len(index.columns.as_slice(), predicates);
    let start_offset = equality_prefix.min(index.columns.len());
    if start_offset + order_by.len() > index.columns.len() {
        return Ok(false);
    }
    if !order_by
        .iter()
        .zip(index.columns[start_offset..].iter())
        .all(|(order, index_column)| order.column.eq_ignore_ascii_case(index_column))
    {
        return Ok(false);
    }
    if range_scan && order_by.len() > 1 {
        return Ok(false);
    }
    if range_scan && start_offset >= used_key_parts {
        return Ok(false);
    }
    Ok(true)
}

pub fn apply_index_order_direction<T>(rows: &mut [T], order_by: &[OrderBy]) {
    if order_by.first().is_some_and(|order| order.descending) {
        rows.reverse();
    }
}

pub fn explain_extra(parts: &[Option<&str>]) -> String {
    parts
        .iter()
        .flatten()
        .copied()
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn explain_key_len(table: &TableCatalog, index_name: &str, used_key_parts: usize) -> Option<u64> {
    let index = table
        .indexes
        .iter()
        .find(|index| index.name.eq_ignore_ascii_case(index_name))?;
    Some(
        index
            .columns
            .iter()
            .take(used_key_parts)
            .map(|column_name| explain_column_key_len(table, column_name))
            .sum(),
    )
}

pub fn explain_column_key_len(table: &TableCatalog, column_name: &str) -> u64 {
    let Some(column) = table
        .columns
        .iter()
        .find(|column| column.name.eq_ignore_ascii_case(column_name))
    else {
        return 0;
    };

    match column.data_type.to_ascii_uppercase().as_str() {
        "INT" | "INTEGER" => 4,
        "BIGINT" => 8,
        _ => 1024,
    }
}

pub fn explain_ref_value(
    table: &TableCatalog,
    index_name: &str,
    used_key_parts: usize,
    predicates: &[Predicate],
) -> Option<String> {
    let index = table
        .indexes
        .iter()
        .find(|index| index.name.eq_ignore_ascii_case(index_name))?;
    let const_parts = index
        .columns
        .iter()
        .take(used_key_parts)
        .take_while(|column_name| {
            predicates.iter().any(|predicate| {
                predicate.column.eq_ignore_ascii_case(column_name)
                    && predicate.operator == SqlPredicateOperator::Eq
            })
        })
        .count();
    if const_parts == 0 {
        None
    } else {
        Some(vec!["const"; const_parts].join(","))
    }
}

pub fn explain_index_prefix_len(columns: &[String], predicates: &[Predicate]) -> usize {
    let mut used_key_parts = 0_usize;

    for column_name in columns {
        let Some(predicate) = find_explain_index_predicate(predicates, column_name) else {
            break;
        };
        used_key_parts += 1;
        if !matches!(predicate.operator, SqlPredicateOperator::Eq) {
            break;
        }
    }

    used_key_parts
}

pub fn explain_index_equality_prefix_len(columns: &[String], predicates: &[Predicate]) -> usize {
    columns
        .iter()
        .take_while(|column_name| {
            predicates.iter().any(|predicate| {
                predicate.column.eq_ignore_ascii_case(column_name)
                    && predicate.operator == SqlPredicateOperator::Eq
            })
        })
        .count()
}

pub fn find_explain_index_predicate<'a>(
    predicates: &'a [Predicate],
    column_name: &str,
) -> Option<&'a Predicate> {
    if let Some(predicate) = predicates.iter().find(|predicate| {
        predicate.column.eq_ignore_ascii_case(column_name)
            && predicate.operator == SqlPredicateOperator::Eq
    }) {
        return Some(predicate);
    }

    predicates.iter().find(|predicate| {
        predicate.column.eq_ignore_ascii_case(column_name)
            && matches!(
                predicate.operator,
                SqlPredicateOperator::Lt
                    | SqlPredicateOperator::Lte
                    | SqlPredicateOperator::Gt
                    | SqlPredicateOperator::Gte
            )
    })
}

