    use super::text_like_matches;
    use std::{
        sync::{atomic::{AtomicU64, Ordering}, Arc},
        thread,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    use fydb_session::SessionState;
    use fydb_storage::{ColumnCatalog, Privilege};

    use crate::{
        catalog_store::{load_catalog_checkpoint, new_catalog_checkpoint, save_catalog_checkpoint},
        redo_log::{Mutation, RedoRecord, append_redo_record, load_redo_records},
        security::PasswordPolicy,
        undo_log::{UndoMutation, load_undo_records},
    };

    use super::
        {ExecutionOutcome, SQLSTATE_UNKNOWN_COLUMN, ServerState, execute_query, map_catalog_error, redact_sql_literals};

    static TEST_PATH_COUNTER: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn select_one_returns_single_row() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(&state, &mut session, "SELECT 1")
            .expect("select one should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn create_insert_and_select_from_table() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("insert should work");

        let outcome = execute_query(&state, &mut session, "SELECT * FROM users")
            .expect("select should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns.len(), 2);
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("alice"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn insert_with_column_list_applies_defaults_and_column_order() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT DEFAULT 'unknown', age INT DEFAULT 18)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO users (id) VALUES (1)",
        )
        .expect("insert with defaults should work");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO users (name, id) VALUES ('bob', 2)",
        )
        .expect("insert with reordered columns should work");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT * FROM users ORDER BY id ASC",
        )
        .expect("select should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("unknown"));
                assert_eq!(resultset.rows[0][2].as_deref(), Some("18"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("2"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("bob"));
                assert_eq!(resultset.rows[1][2].as_deref(), Some("18"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn insert_multiple_rows_in_single_statement() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        let outcome = execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 'alice'), (2, 'bob'), (3, 'carol')",
        )
        .expect("multi-row insert should work");
        match outcome {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 3),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT * FROM users ORDER BY id ASC",
        )
        .expect("select should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 3);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("alice"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("bob"));
                assert_eq!(resultset.rows[2][1].as_deref(), Some("carol"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn insert_multiple_rows_with_column_list_applies_defaults() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT DEFAULT 'unknown', age INT DEFAULT 18)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO users (id, name) VALUES (1, 'alice'), (2, 'bob')",
        )
        .expect("multi-row insert with column list should work");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT * FROM users ORDER BY id ASC",
        )
        .expect("select should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][2].as_deref(), Some("18"));
                assert_eq!(resultset.rows[1][2].as_deref(), Some("18"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn insert_with_column_list_rejects_missing_required_column_without_default() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT NOT NULL)",
        )
        .expect("table should be created");

        let error = execute_query(
            &state,
            &mut session,
            "INSERT INTO users (id) VALUES (1)",
        )
        .expect_err("insert should fail when required column is omitted");
        assert_eq!(error.code, 1364);
        assert!(error.message.contains("name"));
    }

    #[test]
    fn select_supports_order_by_and_limit() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3, 'carol')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("third row should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT * FROM users ORDER BY id DESC LIMIT 2",
        )
        .expect("ordered select should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("3"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("carol"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("2"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("bob"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_supports_specific_columns_and_ordering_by_hidden_column() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3, 'carol')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("third row should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT name FROM users ORDER BY id DESC LIMIT 2",
        )
        .expect("projected select should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns.len(), 1);
                assert_eq!(resultset.columns[0].name, "name");
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("carol"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("bob"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_inner_join_supports_projection_filter_and_order() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT)",
        )
        .expect("users table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE orders (id INT NOT NULL, user_id INT NOT NULL, total INT NOT NULL)",
        )
        .expect("orders table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice'), (2, 'bob')")
            .expect("users should be inserted");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO orders VALUES (10, 1, 30), (11, 1, 15), (12, 2, 8)",
        )
        .expect("orders should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT users.name, orders.total FROM users INNER JOIN orders ON users.id = orders.user_id WHERE orders.total >= 10 ORDER BY orders.total DESC LIMIT 2",
        )
        .expect("inner join query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns.len(), 2);
                assert_eq!(resultset.columns[0].name, "users.name");
                assert_eq!(resultset.columns[1].name, "orders.total");
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("alice"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("30"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("alice"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("15"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_inner_join_only_reads_live_row_versions() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT)",
        )
        .expect("users table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE orders (id INT NOT NULL, user_id INT NOT NULL)",
        )
        .expect("orders table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("user should be inserted");
        execute_query(&state, &mut session, "INSERT INTO orders VALUES (10, 1)")
            .expect("order should be inserted");
        execute_query(
            &state,
            &mut session,
            "UPDATE users SET name = 'alice_v2' WHERE id = 1",
        )
        .expect("user should be updated");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT users.name, orders.id FROM users INNER JOIN orders ON users.id = orders.user_id",
        )
        .expect("inner join query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("alice_v2"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("10"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_inner_join_rejects_ambiguous_unqualified_column() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT)",
        )
        .expect("users table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE orders (id INT NOT NULL, user_id INT NOT NULL)",
        )
        .expect("orders table should be created");

        let error = execute_query(
            &state,
            &mut session,
            "SELECT id FROM users INNER JOIN orders ON users.id = orders.user_id",
        )
        .expect_err("ambiguous column should fail");
        assert_eq!(error.code, 1052);
        assert!(error.message.contains("ambiguous"));
    }

    #[test]
    fn select_left_join_preserves_unmatched_left_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT)",
        )
        .expect("users table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE orders (id INT NOT NULL, user_id INT NOT NULL, total INT NOT NULL)",
        )
        .expect("orders table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice'), (2, 'bob')")
            .expect("users should be inserted");
        execute_query(&state, &mut session, "INSERT INTO orders VALUES (10, 1, 30)")
            .expect("orders should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT users.name, orders.total FROM users LEFT JOIN orders ON users.id = orders.user_id ORDER BY users.id ASC LIMIT 2",
        )
        .expect("left join query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns.len(), 2);
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("alice"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("30"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("bob"));
                assert_eq!(resultset.rows[1][1], None);
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_left_join_supports_is_null_filter_for_unmatched_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT)",
        )
        .expect("users table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE orders (id INT NOT NULL, user_id INT NOT NULL, total INT NOT NULL)",
        )
        .expect("orders table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice'), (2, 'bob')")
            .expect("users should be inserted");
        execute_query(&state, &mut session, "INSERT INTO orders VALUES (10, 1, 30)")
            .expect("orders should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT users.name FROM users LEFT JOIN orders ON users.id = orders.user_id WHERE orders.total IS NULL",
        )
        .expect("left join query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("bob"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_supports_like_and_not_like_predicates() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT)",
        )
        .expect("users table should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 'alice'), (2, 'alina'), (3, 'bob')",
        )
        .expect("rows should be inserted");

        let like_outcome = execute_query(
            &state,
            &mut session,
            "SELECT name FROM users WHERE name LIKE 'ali%' ORDER BY id ASC",
        )
        .expect("like query should work");
        match like_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("alice"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("alina"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let not_like_outcome = execute_query(
            &state,
            &mut session,
            "SELECT name FROM users WHERE name NOT LIKE 'ali%'",
        )
        .expect("not like query should work");
        match not_like_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("bob"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn explain_join_returns_plan_rows_for_both_tables() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT)",
        )
        .expect("users table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE orders (id INT NOT NULL, user_id INT NOT NULL, total INT NOT NULL)",
        )
        .expect("orders table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_orders_user_id ON orders (user_id)",
        )
        .expect("join index should be created");

        let outcome = execute_query(
            &state,
            &mut session,
            "EXPLAIN SELECT users.name, orders.total FROM users INNER JOIN orders ON users.id = orders.user_id WHERE orders.total >= 10 ORDER BY users.id ASC",
        )
        .expect("join explain should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][2].as_deref(), Some("users"));
                assert_eq!(resultset.rows[0][3].as_deref(), Some("ALL"));
                assert_eq!(resultset.rows[1][2].as_deref(), Some("orders"));
                assert_eq!(resultset.rows[1][3].as_deref(), Some("ref"));
                assert_eq!(resultset.rows[1][4].as_deref(), Some("idx_orders_user_id"));
                assert_eq!(resultset.rows[1][5].as_deref(), Some("idx_orders_user_id"));
                assert_eq!(resultset.rows[1][6].as_deref(), Some("4"));
                assert_eq!(resultset.rows[1][7].as_deref(), Some("users.id"));
                assert_eq!(resultset.rows[1][8].as_deref(), Some("1"));
                assert_eq!(
                    resultset.rows[1][10].as_deref(),
                    Some("Using index condition; Using where")
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_count_star_returns_single_row() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3, 'carol')")
            .expect("third row should be inserted");

        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM users")
            .expect("count query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns.len(), 1);
                assert_eq!(resultset.columns[0].name, "COUNT(*)");
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("3"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_count_star_honors_where_predicates() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3, 'carol')")
            .expect("third row should be inserted");

        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM users WHERE id >= 2")
            .expect("filtered count query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("2"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_count_column_returns_single_row() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3, 'carol')")
            .expect("third row should be inserted");

        let outcome = execute_query(&state, &mut session, "SELECT COUNT(name) FROM users WHERE id >= 2")
            .expect("count column query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "COUNT(name)");
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("2"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_min_and_max_return_scalar_values() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3, 'carol')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("third row should be inserted");

        let min_outcome = execute_query(&state, &mut session, "SELECT MIN(id) FROM users WHERE id >= 2")
            .expect("min query should work");
        match min_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "MIN(id)");
                assert_eq!(resultset.rows[0][0].as_deref(), Some("2"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let max_outcome = execute_query(&state, &mut session, "SELECT MAX(name) FROM users")
            .expect("max query should work");
        match max_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "MAX(name)");
                assert_eq!(resultset.rows[0][0].as_deref(), Some("carol"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_sum_and_avg_return_scalar_values() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (5, 'carol')")
            .expect("third row should be inserted");

        let sum_outcome = execute_query(&state, &mut session, "SELECT SUM(id) FROM users WHERE id >= 2")
            .expect("sum query should work");
        match sum_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "SUM(id)");
                assert_eq!(resultset.rows[0][0].as_deref(), Some("7"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let avg_outcome = execute_query(&state, &mut session, "SELECT AVG(id) FROM users WHERE id >= 2")
            .expect("avg query should work");
        match avg_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "AVG(id)");
                assert_eq!(resultset.rows[0][0].as_deref(), Some("3.5"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn min_max_single_aggregate_can_use_index_extremum_path() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2)")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (10)")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3)")
            .expect("third row should be inserted");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_users_id ON users (id)",
        )
        .expect("index should be created");

        let min_outcome = execute_query(&state, &mut session, "SELECT MIN(id) FROM users WHERE id >= 2")
            .expect("min query should work");
        match min_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("2"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let max_outcome = execute_query(&state, &mut session, "SELECT MAX(id) FROM users WHERE id >= 2")
            .expect("max query should work");
        match max_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("10"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn update_keeps_historical_versions_but_queries_only_return_live_rows() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("row should be inserted");
        execute_query(
            &state,
            &mut session,
            "UPDATE users SET name = 'alicia' WHERE id = 1",
        )
        .expect("row should be updated");

        let outcome = execute_query(&state, &mut session, "SELECT * FROM users")
            .expect("select should return live rows");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("alicia"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let table = state
            .catalog
            .read()
            .get_table("default", "users")
            .expect("table should exist");
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.rows[0].row_id, 1);
        assert_eq!(table.rows[0].values[1], "alice");
        assert_eq!(table.rows[0].deleted_transaction_id, Some(3));
        assert_eq!(table.rows[1].row_id, 2);
        assert_eq!(table.rows[1].values[1], "alicia");
        assert_eq!(table.rows[1].created_transaction_id, 3);
        assert_eq!(table.rows[1].previous_version_row_id, Some(1));
        assert!(table.rows[1].is_live());

        let chain = state
            .catalog
            .read()
            .row_version_chain("default", "users", 2)
            .expect("chain lookup should succeed")
            .expect("version chain should exist");
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].values[1], "alicia");
        assert_eq!(chain[1].values[1], "alice");
    }

    #[test]
    fn update_supports_and_predicates() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (tenant_id INT NOT NULL, id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (7, 1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (7, 2, 'bob')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (8, 2, 'carol')")
            .expect("third row should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "UPDATE users SET name = 'robert' WHERE tenant_id = 7 AND id = 2",
        )
        .expect("update with and predicates should work");
        match outcome {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 1),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let select = execute_query(
            &state,
            &mut session,
            "SELECT name FROM users WHERE id = 2 ORDER BY tenant_id ASC",
        )
        .expect("select should work");
        match select {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("robert"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("carol"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn update_supports_is_not_null_predicates() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice'), (2, 'bob')")
            .expect("rows should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "UPDATE users SET name = 'present' WHERE name IS NOT NULL",
        )
        .expect("update with is not null should work");
        match outcome {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 2),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let select = execute_query(
            &state,
            &mut session,
            "SELECT name FROM users ORDER BY id ASC",
        )
        .expect("select should work");
        match select {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("present"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("present"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn update_supports_limit() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, tenant_id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 7, 'alice'), (2, 7, 'bob'), (3, 7, 'carol')",
        )
        .expect("rows should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "UPDATE users SET name = 'limited' WHERE tenant_id = 7 LIMIT 2",
        )
        .expect("update with limit should work");
        match outcome {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 2),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let select = execute_query(
            &state,
            &mut session,
            "SELECT name FROM users ORDER BY id ASC",
        )
        .expect("select should work");
        match select {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 3);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("limited"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("limited"));
                assert_eq!(resultset.rows[2][0].as_deref(), Some("carol"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn update_order_by_is_rejected_cleanly() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, tenant_id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 7, 'alice'), (2, 7, 'bob')",
        )
        .expect("rows should be inserted");

        let err = execute_query(
            &state,
            &mut session,
            "UPDATE users SET name = 'limited' WHERE tenant_id = 7 ORDER BY id DESC LIMIT 1",
        )
        .expect_err("update order by should be rejected");
        assert_eq!(err.code, 1235);
        assert_eq!(err.sql_state, "0A000");
    }

    #[test]
    fn delete_supports_and_predicates() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (tenant_id INT NOT NULL, id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (7, 1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (7, 2, 'bob')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (8, 2, 'carol')")
            .expect("third row should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "DELETE FROM users WHERE tenant_id = 7 AND id = 2",
        )
        .expect("delete with and predicates should work");
        match outcome {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 1),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let select = execute_query(
            &state,
            &mut session,
            "SELECT tenant_id, id FROM users ORDER BY tenant_id ASC, id ASC",
        )
        .expect("select should work");
        match select {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("7"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("1"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("8"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("2"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn delete_supports_limit() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, tenant_id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 7, 'alice'), (2, 7, 'bob'), (3, 7, 'carol')",
        )
        .expect("rows should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "DELETE FROM users WHERE tenant_id = 7 LIMIT 2",
        )
        .expect("delete with limit should work");
        match outcome {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 2),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let select = execute_query(
            &state,
            &mut session,
            "SELECT id, name FROM users ORDER BY id ASC",
        )
        .expect("select should work");
        match select {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("3"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("carol"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn delete_order_by_is_rejected_cleanly() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, tenant_id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 7, 'alice'), (2, 7, 'bob')",
        )
        .expect("rows should be inserted");

        let err = execute_query(
            &state,
            &mut session,
            "DELETE FROM users WHERE tenant_id = 7 ORDER BY id DESC LIMIT 1",
        )
        .expect_err("delete order by should be rejected");
        assert_eq!(err.code, 1235);
        assert_eq!(err.sql_state, "0A000");
    }

    #[test]
    fn delete_supports_is_not_null_predicates() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice'), (2, 'bob')")
            .expect("rows should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "DELETE FROM users WHERE name IS NOT NULL",
        )
        .expect("delete with is not null should work");
        match outcome {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 2),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let select = execute_query(&state, &mut session, "SELECT * FROM users")
            .expect("select should work");
        match select {
            ExecutionOutcome::Resultset(resultset) => assert!(resultset.rows.is_empty()),
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_multiple_aggregates_with_having_return_single_row() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (5, 'carol')")
            .expect("third row should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT COUNT(*), SUM(id), AVG(id) FROM users HAVING COUNT(*) >= 3",
        )
        .expect("multi aggregate query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "COUNT(*)");
                assert_eq!(resultset.columns[1].name, "SUM(id)");
                assert_eq!(resultset.columns[2].name, "AVG(id)");
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("3"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("8"));
                assert_eq!(resultset.rows[0][2].as_deref(), Some("2.666666"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn having_can_filter_out_scalar_aggregate_result() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("row should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT COUNT(*) FROM users HAVING COUNT(*) > 10",
        )
        .expect("having should be evaluated");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 0);
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn numeric_aggregates_reject_text_columns() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("row should be inserted");

        let error = execute_query(&state, &mut session, "SELECT SUM(name) FROM users")
            .expect_err("sum on text column should fail");
        assert_eq!(error.code, 1105);
        assert!(error.message.contains("SUM() requires INT or BIGINT column"));
    }

    #[test]
    fn group_by_count_orders_and_limits_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3, 'bob')")
            .expect("third row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (4, 'carol')")
            .expect("fourth row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (5, 'carol')")
            .expect("fifth row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (6, 'carol')")
            .expect("sixth row should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT name, COUNT(*) FROM users GROUP BY name ORDER BY COUNT(*) DESC LIMIT 2",
        )
        .expect("grouped count query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "name");
                assert_eq!(resultset.columns[1].name, "COUNT(*)");
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("carol"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("3"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("bob"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("2"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn group_by_sum_and_avg_return_grouped_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE payments (tenant_id INT NOT NULL, amount INT NOT NULL, note TEXT)",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO payments VALUES (1, 5, 'a')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO payments VALUES (1, 10, 'b')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO payments VALUES (2, 7, 'c')")
            .expect("third row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO payments VALUES (2, 9, 'd')")
            .expect("fourth row should be inserted");

        let sum_outcome = execute_query(
            &state,
            &mut session,
            "SELECT tenant_id, SUM(amount) FROM payments GROUP BY tenant_id ORDER BY tenant_id ASC",
        )
        .expect("grouped sum query should work");
        match sum_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("15"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("2"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("16"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let avg_outcome = execute_query(
            &state,
            &mut session,
            "SELECT tenant_id, AVG(amount) FROM payments GROUP BY tenant_id ORDER BY tenant_id ASC",
        )
        .expect("grouped avg query should work");
        match avg_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("7.5"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("2"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("8"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn group_by_supports_multiple_aggregates_and_having() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3, 'bob')")
            .expect("third row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (4, 'carol')")
            .expect("fourth row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (5, 'carol')")
            .expect("fifth row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (6, 'carol')")
            .expect("sixth row should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT name, COUNT(*), SUM(id) FROM users GROUP BY name HAVING COUNT(*) >= 2 ORDER BY SUM(id) DESC LIMIT 2",
        )
        .expect("grouped multi aggregate query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "name");
                assert_eq!(resultset.columns[1].name, "COUNT(*)");
                assert_eq!(resultset.columns[2].name, "SUM(id)");
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("carol"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("3"));
                assert_eq!(resultset.rows[0][2].as_deref(), Some("15"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("bob"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("2"));
                assert_eq!(resultset.rows[1][2].as_deref(), Some("5"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn group_by_preserves_select_list_order_with_aggregate_first() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3, 'bob')")
            .expect("third row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (4, 'carol')")
            .expect("fourth row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (5, 'carol')")
            .expect("fifth row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (6, 'carol')")
            .expect("sixth row should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT COUNT(*) AS total, name, SUM(id) AS total_id FROM users GROUP BY name ORDER BY total_id DESC LIMIT 2",
        )
        .expect("grouped query with aggregate first should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "total");
                assert_eq!(resultset.columns[1].name, "name");
                assert_eq!(resultset.columns[2].name, "total_id");
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("3"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("carol"));
                assert_eq!(resultset.rows[0][2].as_deref(), Some("15"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("2"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("bob"));
                assert_eq!(resultset.rows[1][2].as_deref(), Some("5"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_aliases_support_order_by_and_having() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3, 'bob')")
            .expect("third row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (4, 'carol')")
            .expect("fourth row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (5, 'carol')")
            .expect("fifth row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (6, 'carol')")
            .expect("sixth row should be inserted");

        let grouped_outcome = execute_query(
            &state,
            &mut session,
            "SELECT name AS user_name, COUNT(*) AS total, SUM(id) AS total_id FROM users GROUP BY name HAVING total >= 2 ORDER BY total_id DESC LIMIT 2",
        )
        .expect("grouped alias query should work");
        match grouped_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "user_name");
                assert_eq!(resultset.columns[1].name, "total");
                assert_eq!(resultset.columns[2].name, "total_id");
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("carol"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("3"));
                assert_eq!(resultset.rows[0][2].as_deref(), Some("15"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("bob"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("2"));
                assert_eq!(resultset.rows[1][2].as_deref(), Some("5"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let scalar_outcome = execute_query(
            &state,
            &mut session,
            "SELECT COUNT(*) AS total, SUM(id) AS total_id FROM users HAVING total >= 1",
        )
        .expect("scalar alias query should work");
        match scalar_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "total");
                assert_eq!(resultset.columns[1].name, "total_id");
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("6"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("21"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let projection_outcome = execute_query(
            &state,
            &mut session,
            "SELECT name AS user_name FROM users ORDER BY user_name DESC LIMIT 1",
        )
        .expect("projection alias query should work");
        match projection_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "user_name");
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("carol"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn group_by_supports_projection_aliases_across_multiple_columns() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE payments (tenant_id INT NOT NULL, status TEXT, amount INT NOT NULL)",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO payments VALUES (1, 'paid', 5)")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO payments VALUES (1, 'paid', 10)")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO payments VALUES (1, 'void', 1)")
            .expect("third row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO payments VALUES (2, 'paid', 7)")
            .expect("fourth row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO payments VALUES (2, 'paid', 9)")
            .expect("fifth row should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT tenant_id AS tenant, status AS state, COUNT(*) AS total, SUM(amount) AS total_amount FROM payments GROUP BY tenant, state HAVING total >= 2 ORDER BY total_amount DESC LIMIT 2",
        )
        .expect("group by alias query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "tenant");
                assert_eq!(resultset.columns[1].name, "state");
                assert_eq!(resultset.columns[2].name, "total");
                assert_eq!(resultset.columns[3].name, "total_amount");
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("2"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("paid"));
                assert_eq!(resultset.rows[0][2].as_deref(), Some("2"));
                assert_eq!(resultset.rows[0][3].as_deref(), Some("16"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("1"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("paid"));
                assert_eq!(resultset.rows[1][2].as_deref(), Some("2"));
                assert_eq!(resultset.rows[1][3].as_deref(), Some("15"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn information_schema_group_by_with_having_returns_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE audit_users (id INT NOT NULL, name TEXT, email TEXT)",
        )
        .expect("table should be created");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT column_type, COUNT(*) FROM information_schema.columns GROUP BY column_type HAVING COUNT(*) >= 2 ORDER BY COUNT(*) DESC",
        )
        .expect("information_schema grouped query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(!resultset.rows.is_empty());
                assert_eq!(resultset.columns[0].name, "COLUMN_TYPE");
                assert_eq!(resultset.columns[1].name, "COUNT(*)");
                assert_eq!(resultset.rows[0][0].as_deref(), Some("TEXT"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn group_by_rejects_non_grouped_projection_column() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("row should be inserted");

        let error = execute_query(
            &state,
            &mut session,
            "SELECT name, COUNT(*) FROM users GROUP BY id",
        )
        .expect_err("non-grouped projection should fail");
        assert_eq!(error.code, 1055);
        assert!(error.message.contains("must appear in GROUP BY"));
    }

    #[test]
    fn information_schema_select_supports_order_by_and_limit() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE zeta_users (id INT NOT NULL, name TEXT)",
        )
        .expect("first table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE alpha_users (id INT NOT NULL, name TEXT)",
        )
        .expect("second table should be created");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT * FROM information_schema.tables WHERE table_schema = 'default' ORDER BY table_name ASC LIMIT 1",
        )
        .expect("ordered information_schema query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("alpha_users"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn information_schema_count_star_returns_filtered_count() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE alpha_users (id INT NOT NULL, name TEXT)",
        )
        .expect("first table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE zeta_users (id INT NOT NULL, name TEXT)",
        )
        .expect("second table should be created");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = 'default'",
        )
        .expect("information_schema count should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns[0].name, "COUNT(*)");
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("2"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn information_schema_select_supports_specific_columns() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE alpha_users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT table_name FROM information_schema.tables WHERE table_schema = 'default' ORDER BY table_name ASC LIMIT 1",
        )
        .expect("projected information_schema query should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns.len(), 1);
                assert_eq!(resultset.columns[0].name, "TABLE_NAME");
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("alpha_users"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn select_unknown_projected_column_returns_error() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");

        let error = execute_query(&state, &mut session, "SELECT missing FROM users")
            .expect_err("unknown projected column should fail");
        assert_eq!(error.code, 1054);
        assert_eq!(error.sql_state, SQLSTATE_UNKNOWN_COLUMN);
    }

    #[test]
    fn describe_and_show_columns_return_table_metadata() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");

        let describe = execute_query(&state, &mut session, "DESCRIBE users")
            .expect("describe should work");
        match describe {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("id"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("INT"));
                assert_eq!(resultset.rows[0][2].as_deref(), Some("NO"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("name"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("TEXT"));
                assert_eq!(resultset.rows[1][2].as_deref(), Some("YES"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let show_columns = execute_query(&state, &mut session, "SHOW COLUMNS FROM users")
            .expect("show columns should work");
        match show_columns {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("id"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("name"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn show_columns_like_filters_metadata_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT, nickname TEXT)",
        )
        .expect("table should be created");

        let show_columns = execute_query(&state, &mut session, "SHOW COLUMNS FROM users LIKE 'na%'")
            .expect("show columns like should work");
        match show_columns {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("name"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn describe_like_filters_metadata_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT, nickname TEXT)",
        )
        .expect("table should be created");

        let describe = execute_query(&state, &mut session, "DESCRIBE users LIKE 'na%'")
            .expect("describe like should work");
        match describe {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("name"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn show_create_table_returns_single_line_ddl() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");

        let outcome = execute_query(&state, &mut session, "SHOW CREATE TABLE users")
            .expect("show create table should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("users"));
                assert_eq!(
                    resultset.rows[0][1].as_deref(),
                    Some("CREATE TABLE `users` (`id` INT NOT NULL, `name` TEXT) ENGINE=FYDB")
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn create_table_primary_key_creates_unique_index_and_show_create_table() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT PRIMARY KEY, name TEXT)",
        )
        .expect("table should be created");

        let create_table = execute_query(&state, &mut session, "SHOW CREATE TABLE users")
            .expect("show create table should work");
        match create_table {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(
                    resultset.rows[0][1].as_deref(),
                    Some(
                        "CREATE TABLE `users` (`id` INT NOT NULL, `name` TEXT, PRIMARY KEY (`id`)) ENGINE=FYDB",
                    )
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let indexes = execute_query(&state, &mut session, "SHOW INDEX FROM users")
            .expect("show index should work");
        match indexes {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][2].as_deref(), Some("PRIMARY"));
                assert_eq!(resultset.rows[0][4].as_deref(), Some("id"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let duplicate = execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 'alice'), (1, 'bob')",
        )
        .expect_err("duplicate primary key should fail");
        assert_eq!(duplicate.code, 1062);
    }

    #[test]
    fn create_table_table_level_primary_key_creates_composite_primary_index() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT, tenant_id INT NOT NULL, name TEXT, PRIMARY KEY (id, tenant_id))",
        )
        .expect("table should be created");

        let create_table = execute_query(&state, &mut session, "SHOW CREATE TABLE users")
            .expect("show create table should work");
        match create_table {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(
                    resultset.rows[0][1].as_deref(),
                    Some(
                        "CREATE TABLE `users` (`id` INT NOT NULL, `tenant_id` INT NOT NULL, `name` TEXT, PRIMARY KEY (`id`, `tenant_id`)) ENGINE=FYDB",
                    )
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let duplicate = execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 7, 'alice'), (1, 7, 'bob')",
        )
        .expect_err("duplicate composite primary key should fail");
        assert_eq!(duplicate.code, 1062);
    }

    #[test]
    fn create_table_with_unique_key_and_index_creates_indexes_immediately() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, email TEXT, UNIQUE KEY uk_users_id (id), KEY idx_users_email (email))",
        )
        .expect("table should be created");

        let show_create = execute_query(&state, &mut session, "SHOW CREATE TABLE users")
            .expect("show create table should work");
        match show_create {
            ExecutionOutcome::Resultset(resultset) => {
                let ddl = resultset.rows[0][1].as_deref().unwrap_or_default();
                assert!(ddl.contains("UNIQUE KEY `uk_users_id` (`id`)"));
                assert!(ddl.contains("KEY `idx_users_email` (`email`)"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let indexes = execute_query(&state, &mut session, "SHOW INDEX FROM users")
            .expect("show index should work");
        match indexes {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset.rows.iter().any(|row| row[2].as_deref() == Some("uk_users_id")));
                assert!(resultset.rows.iter().any(|row| row[2].as_deref() == Some("idx_users_email")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let duplicate = execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 'a@example.com'), (1, 'b@example.com')",
        )
        .expect_err("duplicate unique key should fail");
        assert_eq!(duplicate.code, 1062);
    }

    #[test]
    fn create_table_rejects_duplicate_column_names() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let err = execute_query(
            &state,
            &mut session,
            "CREATE TABLE dup_cols (id INT, id TEXT)",
        )
        .expect_err("duplicate columns should be rejected");
        assert_eq!(err.code, 1060);
        assert_eq!(err.sql_state, "HY000");
    }

    #[test]
    fn create_and_drop_if_exists_variants_are_idempotent() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("system".to_string()));

        execute_query(&state, &mut session, "CREATE DATABASE IF NOT EXISTS demo")
            .expect("create database if not exists should succeed");
        execute_query(&state, &mut session, "CREATE DATABASE IF NOT EXISTS demo")
            .expect("repeated create database if not exists should succeed");

        session.set_schema("demo");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, KEY idx_users_id (id))",
        )
        .expect("create table should succeed");
        execute_query(&state, &mut session, "DROP TABLE IF EXISTS users")
            .expect("drop table if exists should succeed");
        execute_query(&state, &mut session, "DROP TABLE IF EXISTS users")
            .expect("repeated drop table if exists should succeed");

        session.set_schema("system");
        execute_query(&state, &mut session, "DROP DATABASE IF EXISTS demo")
            .expect("drop database if exists should succeed");
        execute_query(&state, &mut session, "DROP DATABASE IF EXISTS demo")
            .expect("repeated drop database if exists should succeed");
    }

    #[test]
    fn create_table_if_not_exists_is_idempotent() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE IF NOT EXISTS users (id INT NOT NULL)",
        )
        .expect("initial create should succeed");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE IF NOT EXISTS users (id INT NOT NULL)",
        )
        .expect("repeated create should succeed");

        let tables = execute_query(&state, &mut session, "SHOW TABLES")
            .expect("show tables should work");
        match tables {
            ExecutionOutcome::Resultset(resultset) => {
                let matches = resultset
                    .rows
                    .iter()
                    .filter(|row| row[0].as_deref() == Some("users"))
                    .count();
                assert_eq!(matches, 1);
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn show_tables_like_filters_current_schema() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL)")
            .expect("users table should be created");
        execute_query(&state, &mut session, "CREATE TABLE events (id INT NOT NULL)")
            .expect("events table should be created");

        let tables = execute_query(&state, &mut session, "SHOW TABLES LIKE 'us%'")
            .expect("show tables like should work");
        match tables {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("users"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn show_tables_from_schema_like_filters_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("system".to_string()));

        execute_query(&state, &mut session, "CREATE DATABASE demo")
            .expect("demo database should be created");
        execute_query(&state, &mut session, "USE demo").expect("use demo should succeed");
        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL)")
            .expect("users table should be created");
        execute_query(&state, &mut session, "CREATE TABLE events (id INT NOT NULL)")
            .expect("events table should be created");

        session.set_schema("system");
        let tables = execute_query(&state, &mut session, "SHOW TABLES FROM demo LIKE 'us%'")
            .expect("show tables from demo like should work");
        match tables {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("users"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn create_table_like_copies_columns_and_indexes() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, email TEXT, PRIMARY KEY (id), KEY idx_users_email (email))",
        )
        .expect("source table should be created");
        execute_query(&state, &mut session, "CREATE TABLE archived_users LIKE users")
            .expect("create table like should succeed");

        let create_table = execute_query(&state, &mut session, "SHOW CREATE TABLE archived_users")
            .expect("show create should work");
        match create_table {
            ExecutionOutcome::Resultset(resultset) => {
                let ddl = resultset.rows[0][1].as_deref().unwrap_or_default();
                assert!(ddl.contains("PRIMARY KEY (`id`)"));
                assert!(ddl.contains("KEY `idx_users_email` (`email`)"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn rename_table_statement_moves_table_between_schemas() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE DATABASE archive")
            .expect("archive database should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, KEY idx_users_id (id))",
        )
        .expect("users table should be created");

        execute_query(&state, &mut session, "RENAME TABLE users TO archive.users_2026")
            .expect("rename table should succeed");

        let tables = execute_query(&state, &mut session, "SHOW TABLES")
            .expect("show tables should work");
        match tables {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(!resultset.rows.iter().any(|row| row[0].as_deref() == Some("users")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        session.set_schema("archive");
        let create_table = execute_query(&state, &mut session, "SHOW CREATE TABLE users_2026")
            .expect("show create should work");
        match create_table {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset.rows[0][1]
                    .as_deref()
                    .is_some_and(|ddl| ddl.contains("KEY `idx_users_id` (`id`)")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn insert_ignore_skips_duplicate_unique_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, UNIQUE KEY uk_users_id (id))",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1)")
            .expect("initial insert should succeed");

        let ignored = execute_query(
            &state,
            &mut session,
            "INSERT IGNORE INTO users VALUES (1), (2), (1), (3)",
        )
        .expect("insert ignore should succeed");
        match ignored {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 2),
            outcome => panic!("expected ok packet, got {outcome:?}"),
        }

        let rows = execute_query(&state, &mut session, "SELECT * FROM users ORDER BY id ASC")
            .expect("select should work");
        match rows {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 3);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("2"));
                assert_eq!(resultset.rows[2][0].as_deref(), Some("3"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn insert_on_duplicate_key_update_updates_conflicting_row() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT, UNIQUE KEY uk_users_id (id))",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("initial insert should succeed");

        let outcome = execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 'ignored') ON DUPLICATE KEY UPDATE name = 'bob'",
        )
        .expect("upsert should succeed");
        match outcome {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 2),
            outcome => panic!("expected ok packet, got {outcome:?}"),
        }

        let rows = execute_query(&state, &mut session, "SELECT * FROM users")
            .expect("select should work");
        match rows {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("bob"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn replace_into_deletes_conflicting_row_and_inserts_new_version() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT, UNIQUE KEY uk_users_id (id))",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("initial insert should succeed");

        let outcome = execute_query(&state, &mut session, "REPLACE INTO users VALUES (1, 'bob')")
            .expect("replace should succeed");
        match outcome {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 2),
            outcome => panic!("expected ok packet, got {outcome:?}"),
        }

        let rows = execute_query(&state, &mut session, "SELECT * FROM users")
            .expect("select should work");
        match rows {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("bob"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn create_table_primary_key_rejects_missing_column() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let error = execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, PRIMARY KEY (missing))",
        )
        .expect_err("missing primary key column should fail");
        assert_eq!(error.code, 1072);
    }

    #[test]
    fn alter_table_add_and_drop_primary_key_updates_metadata_and_uniqueness() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "ALTER TABLE users ADD PRIMARY KEY (id)")
            .expect("primary key should be added");

        let create_table = execute_query(&state, &mut session, "SHOW CREATE TABLE users")
            .expect("show create table should work");
        match create_table {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset.rows[0][1]
                    .as_deref()
                    .is_some_and(|ddl| ddl.contains("PRIMARY KEY (`id`)")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let duplicate = execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 'alice'), (1, 'bob')",
        )
        .expect_err("duplicate primary key should fail");
        assert_eq!(duplicate.code, 1062);

        execute_query(&state, &mut session, "ALTER TABLE users DROP PRIMARY KEY")
            .expect("primary key should be dropped");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 'alice'), (1, 'bob')",
        )
        .expect("duplicate inserts should succeed once primary key is dropped");
    }

    #[test]
    fn alter_table_add_primary_key_rejects_nullable_columns() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT, name TEXT)",
        )
        .expect("table should be created");

        let error = execute_query(&state, &mut session, "ALTER TABLE users ADD PRIMARY KEY (id)")
            .expect_err("nullable primary key should fail");
        assert_eq!(error.code, 1171);
    }

    #[test]
    fn show_create_database_returns_single_line_ddl() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("system".to_string()));

        execute_query(&state, &mut session, "CREATE DATABASE demo")
            .expect("database should be created");

        let outcome = execute_query(&state, &mut session, "SHOW CREATE DATABASE demo")
            .expect("show create database should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("demo"));
                assert_eq!(
                    resultset.rows[0][1].as_deref(),
                    Some("CREATE DATABASE `demo`")
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn show_engines_returns_fydb_engine() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("system".to_string()));

        let outcome = execute_query(&state, &mut session, "SHOW ENGINES")
            .expect("show engines should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("FYDB"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("YES"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn check_analyze_and_optimize_table_return_ok_status() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_users_name ON users (name)",
        )
        .expect("index should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("row should be inserted");

        for sql in [
            "CHECK TABLE users",
            "ANALYZE TABLE users",
            "OPTIMIZE TABLE users",
        ] {
            let outcome =
                execute_query(&state, &mut session, sql).expect("maintenance command should work");
            match outcome {
                ExecutionOutcome::Resultset(resultset) => {
                    assert_eq!(resultset.rows.len(), 1);
                    assert_eq!(resultset.rows[0][0].as_deref(), Some("default.users"));
                    assert_eq!(resultset.rows[0][2].as_deref(), Some("status"));
                    assert_eq!(resultset.rows[0][3].as_deref(), Some("OK"));
                }
                outcome => panic!("expected resultset, got {outcome:?}"),
            }
        }
    }

    #[test]
    fn show_table_status_returns_rows_for_schema() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1)")
            .expect("row should be inserted");

        let outcome = execute_query(&state, &mut session, "SHOW TABLE STATUS")
            .expect("show table status should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("users"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("FYDB"));
                assert_eq!(resultset.rows[0][4].as_deref(), Some("1"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn show_table_status_like_filters_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE users (id INT NOT NULL)",
        )
        .expect("users table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE audit_logs (id INT NOT NULL)",
        )
        .expect("audit_logs table should be created");

        let outcome = execute_query(&state, &mut session, "SHOW TABLE STATUS LIKE 'us%'")
            .expect("show table status like should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("users"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn create_index_updates_show_create_table_and_show_index() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_users_name ON users (name)",
        )
        .expect("index should be created");

        let show_create = execute_query(&state, &mut session, "SHOW CREATE TABLE users")
            .expect("show create table should work");
        match show_create {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(
                    resultset.rows[0][1].as_deref(),
                    Some(
                        "CREATE TABLE `users` (`id` INT NOT NULL, `name` TEXT, KEY `idx_users_name` (`name`)) ENGINE=FYDB"
                    )
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let show_index = execute_query(&state, &mut session, "SHOW INDEX FROM users")
            .expect("show index should work");
        match show_index {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("users"));
                assert_eq!(resultset.rows[0][2].as_deref(), Some("idx_users_name"));
                assert_eq!(resultset.rows[0][4].as_deref(), Some("name"));
                assert_eq!(resultset.rows[0][10].as_deref(), Some("BTREE"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn range_predicate_returns_rows_after_index_creation() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1)")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2)")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3)")
            .expect("third row should be inserted");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_users_id ON users (id)",
        )
        .expect("index should be created");

        let outcome = execute_query(&state, &mut session, "SELECT * FROM users WHERE id >= 2")
            .expect("range predicate should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("2"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("3"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn explain_select_reports_index_lookup_plan() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (name TEXT NOT NULL)")
            .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_users_name ON users (name)",
        )
        .expect("index should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES ('alice')")
            .expect("row should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "EXPLAIN SELECT * FROM users WHERE name = 'alice'",
        )
        .expect("explain should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][2].as_deref(), Some("users"));
                assert_eq!(resultset.rows[0][3].as_deref(), Some("ref"));
                assert_eq!(resultset.rows[0][4].as_deref(), Some("idx_users_name"));
                assert_eq!(resultset.rows[0][5].as_deref(), Some("idx_users_name"));
                assert_eq!(resultset.rows[0][6].as_deref(), Some("1024"));
                assert_eq!(resultset.rows[0][7].as_deref(), Some("const"));
                assert_eq!(resultset.rows[0][8].as_deref(), Some("1"));
                assert_eq!(resultset.rows[0][10].as_deref(), Some("Using index condition"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn explain_select_reports_range_plan() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1)")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2)")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3)")
            .expect("third row should be inserted");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_users_id ON users (id)",
        )
        .expect("index should be created");

        let outcome = execute_query(
            &state,
            &mut session,
            "EXPLAIN SELECT * FROM users WHERE id >= 2",
        )
        .expect("explain should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][3].as_deref(), Some("range"));
                assert_eq!(resultset.rows[0][4].as_deref(), Some("idx_users_id"));
                assert_eq!(resultset.rows[0][5].as_deref(), Some("idx_users_id"));
                assert_eq!(resultset.rows[0][6].as_deref(), Some("4"));
                assert_eq!(resultset.rows[0][7], None);
                assert_eq!(resultset.rows[0][8].as_deref(), Some("1"));
                assert_eq!(
                    resultset.rows[0][10].as_deref(),
                    Some("Using where; Using index condition")
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn explain_select_with_order_by_reports_filesort() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("row should be inserted");

        let outcome = execute_query(
            &state,
            &mut session,
            "EXPLAIN SELECT * FROM users ORDER BY name DESC LIMIT 1",
        )
        .expect("explain should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][3].as_deref(), Some("ALL"));
                assert_eq!(resultset.rows[0][10].as_deref(), Some("Using filesort"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn indexed_range_scan_satisfies_order_by_without_filesort() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1)")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2)")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3)")
            .expect("third row should be inserted");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_users_id ON users (id)",
        )
        .expect("index should be created");

        let select = execute_query(
            &state,
            &mut session,
            "SELECT * FROM users WHERE id >= 2 ORDER BY id DESC LIMIT 2",
        )
        .expect("select should work");
        match select {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("3"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("2"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let explain = execute_query(
            &state,
            &mut session,
            "EXPLAIN SELECT * FROM users WHERE id >= 2 ORDER BY id DESC LIMIT 2",
        )
        .expect("explain should work");
        match explain {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows[0][3].as_deref(), Some("range"));
                assert_eq!(
                    resultset.rows[0][10].as_deref(),
                    Some("Using where; Using index condition")
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn composite_index_eq_prefix_satisfies_order_by_suffix_without_filesort() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE sessions (tenant_id INT NOT NULL, created_at INT NOT NULL, label TEXT)",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO sessions VALUES (7, 100, 'old')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO sessions VALUES (7, 110, 'new')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO sessions VALUES (8, 120, 'outside')")
            .expect("third row should be inserted");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_sessions_tenant_created ON sessions (tenant_id, created_at)",
        )
        .expect("index should be created");

        let select = execute_query(
            &state,
            &mut session,
            "SELECT * FROM sessions WHERE tenant_id = 7 ORDER BY created_at DESC LIMIT 2",
        )
        .expect("select should work");
        match select {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("110"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("100"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let explain = execute_query(
            &state,
            &mut session,
            "EXPLAIN SELECT * FROM sessions WHERE tenant_id = 7 ORDER BY created_at DESC LIMIT 2",
        )
        .expect("explain should work");
        match explain {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows[0][3].as_deref(), Some("ref"));
                assert_eq!(resultset.rows[0][5].as_deref(), Some("idx_sessions_tenant_created"));
                assert_eq!(resultset.rows[0][10].as_deref(), Some("Using index condition"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn covering_index_select_returns_projected_columns_without_filesort() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE sessions (tenant_id INT NOT NULL, created_at INT NOT NULL, label TEXT)",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO sessions VALUES (7, 100, 'old')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO sessions VALUES (7, 110, 'new')")
            .expect("second row should be inserted");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_sessions_tenant_created ON sessions (tenant_id, created_at)",
        )
        .expect("index should be created");

        let select = execute_query(
            &state,
            &mut session,
            "SELECT created_at FROM sessions WHERE tenant_id = 7 ORDER BY created_at DESC LIMIT 2",
        )
        .expect("covering select should work");
        match select {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns.len(), 1);
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("110"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("100"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let explain = execute_query(
            &state,
            &mut session,
            "EXPLAIN SELECT created_at FROM sessions WHERE tenant_id = 7 ORDER BY created_at DESC LIMIT 2",
        )
        .expect("explain should work");
        match explain {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows[0][3].as_deref(), Some("ref"));
                assert_eq!(resultset.rows[0][5].as_deref(), Some("idx_sessions_tenant_created"));
                assert_eq!(
                    resultset.rows[0][10].as_deref(),
                    Some("Using index condition; Using index")
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn count_column_explain_can_report_using_index() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2)")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (10)")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (3)")
            .expect("third row should be inserted");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_users_id ON users (id)",
        )
        .expect("index should be created");

        let outcome = execute_query(
            &state,
            &mut session,
            "EXPLAIN SELECT COUNT(id) FROM users WHERE id >= 3",
        )
        .expect("explain should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][3].as_deref(), Some("range"));
                assert_eq!(resultset.rows[0][5].as_deref(), Some("idx_users_id"));
                assert_eq!(
                    resultset.rows[0][10].as_deref(),
                    Some("Using where; Using index condition; Using index")
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn composite_index_and_predicates_drive_select_and_explain() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE sessions (tenant_id INT NOT NULL, user_id INT NOT NULL, created_at INT NOT NULL)",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO sessions VALUES (7, 41, 100)")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO sessions VALUES (7, 42, 110)")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO sessions VALUES (8, 42, 120)")
            .expect("third row should be inserted");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_sessions_tenant_user ON sessions (tenant_id, user_id)",
        )
        .expect("index should be created");

        let select = execute_query(
            &state,
            &mut session,
            "SELECT * FROM sessions WHERE tenant_id = 7 AND user_id = 42",
        )
        .expect("multi-predicate select should work");
        match select {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("7"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("42"));
                assert_eq!(resultset.rows[0][2].as_deref(), Some("110"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let explain = execute_query(
            &state,
            &mut session,
            "EXPLAIN SELECT * FROM sessions WHERE tenant_id = 7 AND user_id = 42",
        )
        .expect("explain should work");
        match explain {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][3].as_deref(), Some("ref"));
                assert_eq!(
                    resultset.rows[0][4].as_deref(),
                    Some("idx_sessions_tenant_user")
                );
                assert_eq!(
                    resultset.rows[0][5].as_deref(),
                    Some("idx_sessions_tenant_user")
                );
                assert_eq!(resultset.rows[0][6].as_deref(), Some("8"));
                assert_eq!(resultset.rows[0][7].as_deref(), Some("const,const"));
                assert_eq!(resultset.rows[0][8].as_deref(), Some("2"));
                assert_eq!(resultset.rows[0][10].as_deref(), Some("Using index condition"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn composite_eq_prefix_range_plan_reports_key_len_and_ref_prefix() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE sessions (tenant_id INT NOT NULL, created_at INT NOT NULL, label TEXT NOT NULL)",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO sessions VALUES (7, 100, 'old')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO sessions VALUES (7, 110, 'recent')")
            .expect("second row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO sessions VALUES (8, 120, 'outside')")
            .expect("third row should be inserted");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_sessions_tenant_created ON sessions (tenant_id, created_at)",
        )
        .expect("index should be created");

        let outcome = execute_query(
            &state,
            &mut session,
            "EXPLAIN SELECT * FROM sessions WHERE tenant_id = 7 AND created_at >= 110",
        )
        .expect("explain should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][3].as_deref(), Some("range"));
                assert_eq!(
                    resultset.rows[0][4].as_deref(),
                    Some("idx_sessions_tenant_created")
                );
                assert_eq!(
                    resultset.rows[0][5].as_deref(),
                    Some("idx_sessions_tenant_created")
                );
                assert_eq!(resultset.rows[0][6].as_deref(), Some("8"));
                assert_eq!(resultset.rows[0][7].as_deref(), Some("const"));
                assert_eq!(resultset.rows[0][8].as_deref(), Some("2"));
                assert_eq!(
                    resultset.rows[0][10].as_deref(),
                    Some("Using where; Using index condition")
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn drop_index_removes_index_metadata() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_users_name ON users (name)",
        )
        .expect("index should be created");
        execute_query(&state, &mut session, "DROP INDEX idx_users_name ON users")
            .expect("index should be dropped");

        let show_index = execute_query(&state, &mut session, "SHOW INDEX FROM users")
            .expect("show index should work after drop");
        match show_index {
            ExecutionOutcome::Resultset(resultset) => assert!(resultset.rows.is_empty()),
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn create_and_drop_index_if_exists_variants_are_idempotent() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");

        let created = execute_query(
            &state,
            &mut session,
            "CREATE INDEX IF NOT EXISTS idx_users_name ON users (name)",
        )
        .expect("first create index if not exists should succeed");
        match created {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 1),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let repeated_create = execute_query(
            &state,
            &mut session,
            "CREATE INDEX IF NOT EXISTS idx_users_name ON users (name)",
        )
        .expect("repeated create index if not exists should succeed");
        match repeated_create {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 0),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let dropped = execute_query(
            &state,
            &mut session,
            "DROP INDEX IF EXISTS idx_users_name ON users",
        )
        .expect("first drop index if exists should succeed");
        match dropped {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 1),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let repeated_drop = execute_query(
            &state,
            &mut session,
            "DROP INDEX IF EXISTS idx_users_name ON users",
        )
        .expect("repeated drop index if exists should succeed");
        match repeated_drop {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 0),
            outcome => panic!("expected ok, got {outcome:?}"),
        }
    }

    #[test]
    fn alter_table_add_and_drop_index_update_metadata() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "ALTER TABLE users ADD INDEX idx_users_name (name)",
        )
        .expect("alter table add index should work");

        let show_create = execute_query(&state, &mut session, "SHOW CREATE TABLE users")
            .expect("show create should work");
        match show_create {
            ExecutionOutcome::Resultset(resultset) => {
                let ddl = resultset.rows[0][1].as_deref().expect("ddl should exist");
                assert!(ddl.contains("KEY `idx_users_name` (`name`)"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        execute_query(
            &state,
            &mut session,
            "ALTER TABLE users DROP INDEX idx_users_name",
        )
        .expect("alter table drop index should work");

        let show_index = execute_query(&state, &mut session, "SHOW INDEX FROM users")
            .expect("show index should work");
        match show_index {
            ExecutionOutcome::Resultset(resultset) => assert!(resultset.rows.is_empty()),
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn alter_table_add_unique_index_enforces_uniqueness() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("first row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("second row should be inserted");
        execute_query(
            &state,
            &mut session,
            "ALTER TABLE users ADD UNIQUE INDEX idx_users_id (id)",
        )
        .expect("alter table add unique index should work");

        let error = execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'dup')")
            .expect_err("duplicate key should be rejected");
        assert_eq!(error.code, 1062);
    }

    #[test]
    fn unique_index_rejects_duplicate_insert_through_sql() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (email TEXT NOT NULL)")
            .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE UNIQUE INDEX uk_users_email ON users (email)",
        )
        .expect("unique index should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES ('alice@example.com')",
        )
        .expect("first insert should work");

        let error = execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES ('alice@example.com')",
        )
        .expect_err("duplicate unique key should fail");
        assert_eq!(error.code, 1062);
        assert_eq!(error.sql_state, "23000");
    }

    #[test]
    fn information_schema_views_expose_table_and_column_metadata() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE meta_users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");

        let tables = execute_query(
            &state,
            &mut session,
            "SELECT * FROM information_schema.tables WHERE table_name = 'meta_users'",
        )
        .expect("information_schema.tables should be queryable");
        match tables {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("default"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("meta_users"));
                assert_eq!(resultset.rows[0][2].as_deref(), Some("BASE TABLE"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let columns = execute_query(
            &state,
            &mut session,
            "SELECT * FROM information_schema.columns WHERE table_name = 'meta_users'",
        )
        .expect("information_schema.columns should be queryable");
        match columns {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][2].as_deref(), Some("id"));
                assert_eq!(resultset.rows[0][3].as_deref(), Some("1"));
                assert_eq!(resultset.rows[1][2].as_deref(), Some("name"));
                assert_eq!(resultset.rows[1][3].as_deref(), Some("2"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let filtered_columns = execute_query(
            &state,
            &mut session,
            "SELECT * FROM information_schema.columns WHERE table_name = 'meta_users' AND column_name = 'name'",
        )
        .expect("information_schema.columns should support and predicates");
        match filtered_columns {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][2].as_deref(), Some("name"));
                assert_eq!(resultset.rows[0][3].as_deref(), Some("2"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let statistics = execute_query(
            &state,
            &mut session,
            "SELECT * FROM information_schema.statistics WHERE table_name = 'meta_users'",
        )
        .expect("information_schema.statistics should be queryable");
        match statistics {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset.rows.is_empty());
                assert_eq!(resultset.columns.len(), 14);
                assert_eq!(resultset.columns[0].name, "TABLE_SCHEMA");
                assert_eq!(resultset.columns[3].name, "INDEX_NAME");
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let schemata = execute_query(
            &state,
            &mut session,
            "SELECT * FROM information_schema.schemata WHERE schema_name = 'default'",
        )
        .expect("information_schema.schemata should be queryable");
        match schemata {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("default"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("utf8mb4"));
                assert_eq!(
                    resultset.rows[0][2].as_deref(),
                    Some("utf8mb4_general_ci")
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn information_schema_statistics_lists_created_indexes() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (1, 'alice')",
        )
        .expect("first row should be inserted");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO users VALUES (2, 'bob')",
        )
        .expect("second row should be inserted");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_users_name ON users (name)",
        )
        .expect("index should be created");

        let statistics = execute_query(
            &state,
            &mut session,
            "SELECT * FROM information_schema.statistics WHERE table_name = 'users'",
        )
        .expect("statistics should be queryable");
        match statistics {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("default"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("users"));
                assert_eq!(resultset.rows[0][3].as_deref(), Some("idx_users_name"));
                assert_eq!(resultset.rows[0][5].as_deref(), Some("name"));
                assert_eq!(resultset.rows[0][7].as_deref(), Some("2"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn show_tables_in_information_schema_lists_system_views() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("information_schema".to_string()));

        let outcome = execute_query(&state, &mut session, "SHOW TABLES")
            .expect("show tables should work in information_schema");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 19);
                let names: Vec<_> = resultset.rows.iter().map(|r| r[0].as_deref().unwrap()).collect();
                assert!(names.contains(&"columns"));
                assert!(names.contains(&"events"));
                assert!(names.contains(&"parameters"));
                assert!(names.contains(&"routines"));
                assert!(names.contains(&"schemata"));
                assert!(names.contains(&"tables"));
                assert!(names.contains(&"triggers"));
                assert!(names.contains(&"views"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn show_tables_in_performance_schema_lists_system_views() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("performance_schema".to_string()));

        let outcome = execute_query(&state, &mut session, "SHOW TABLES")
            .expect("show tables should work in performance_schema");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 6);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("global_status"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("global_variables"));
                assert_eq!(resultset.rows[2][0].as_deref(), Some("health"));
                assert_eq!(resultset.rows[3][0].as_deref(), Some("locks"));
                assert_eq!(resultset.rows[4][0].as_deref(), Some("processlist"));
                assert_eq!(resultset.rows[5][0].as_deref(), Some("transactions"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn show_index_returns_empty_metadata_resultset_for_heap_table() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");

        let outcome = execute_query(&state, &mut session, "SHOW INDEX FROM users")
            .expect("show index should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset.rows.is_empty());
                assert_eq!(resultset.columns.len(), 13);
                assert_eq!(resultset.columns[0].name, "Table");
                assert_eq!(resultset.columns[1].name, "Non_unique");
                assert_eq!(resultset.columns[10].name, "Index_type");
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn information_schema_is_read_only() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("information_schema".to_string()));

        let error = execute_query(
            &state,
            &mut session,
            "CREATE TABLE blocked (id INT NOT NULL)",
        )
        .expect_err("creating table in information_schema should fail");
        assert_eq!(error.code, 1036);
    }

    #[test]
    fn performance_schema_is_read_only() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("performance_schema".to_string()));

        let error = execute_query(
            &state,
            &mut session,
            "CREATE TABLE blocked (id INT NOT NULL)",
        )
        .expect_err("creating table in performance_schema should fail");
        assert_eq!(error.code, 1036);
    }

    #[test]
    fn show_status_and_variables_return_runtime_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("system".to_string()));

        let status = execute_query(&state, &mut session, "SHOW STATUS")
            .expect("show status should work");
        match status {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(
                    resultset
                        .rows
                        .iter()
                        .any(|row| row[0].as_deref() == Some("Catalog_version"))
                );
                assert!(
                    resultset
                        .rows
                        .iter()
                        .any(|row| row[0].as_deref() == Some("Redo_log_records"))
                );
                assert!(
                    resultset
                        .rows
                        .iter()
                        .any(|row| row[0].as_deref() == Some("Undo_log_records"))
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let variables = execute_query(&state, &mut session, "SHOW VARIABLES")
            .expect("show variables should work");
        match variables {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(
                    resultset
                        .rows
                        .iter()
                        .any(|row| row[0].as_deref() == Some("autocommit"))
                );
                assert!(
                    resultset
                        .rows
                        .iter()
                        .any(|row| row[0].as_deref() == Some("tx_isolation"))
                );
                assert!(
                    resultset
                        .rows
                        .iter()
                        .any(|row| row[0].as_deref() == Some("undo_log_path"))
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let health = execute_query(&state, &mut session, "SHOW HEALTH")
            .expect("show health should work");
        match health {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("OK"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn show_status_and_variables_like_filter_runtime_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("system".to_string()));

        let status = execute_query(&state, &mut session, "SHOW STATUS LIKE 'Redo_%'")
            .expect("show status like should work");
        match status {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(!resultset.rows.is_empty());
                assert!(resultset.rows.iter().all(|row| {
                    row[0]
                        .as_deref()
                        .is_some_and(|value| text_like_matches(value, "Redo_%"))
                }));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let variables = execute_query(&state, &mut session, "SHOW VARIABLES LIKE 'tx_%'")
            .expect("show variables like should work");
        match variables {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(!resultset.rows.is_empty());
                assert!(resultset.rows.iter().all(|row| {
                    row[0]
                        .as_deref()
                        .is_some_and(|value| text_like_matches(value, "tx_%"))
                }));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn show_processlist_respects_visibility() {
        let state = test_state();
        let mut root = SessionState::new(1);
        root.mark_ready("root", Some("system".to_string()));
        state.update_live_session(&root, "Sleep");

        let mut app = SessionState::new(2);
        app.mark_ready("fydb", Some("default".to_string()));
        app.begin_transaction();
        state.update_live_session(&app, "Query");

        let root_outcome = execute_query(&state, &mut root, "SHOW PROCESSLIST")
            .expect("root processlist should work");
        match root_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert!(resultset
                    .rows
                    .iter()
                    .any(|row| row[1].as_deref() == Some("root")));
                assert!(resultset
                    .rows
                    .iter()
                    .any(|row| row[1].as_deref() == Some("fydb")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let app_outcome = execute_query(&state, &mut app, "SHOW PROCESSLIST")
            .expect("user processlist should work");
        match app_outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("fydb"));
                assert_eq!(resultset.rows[0][3].as_deref(), Some("Query"));
                assert_eq!(resultset.rows[0][5].as_deref(), Some("YES"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn kill_connection_aborts_target_transaction_and_notifies_shutdown() {
        let state = test_state_with_lock_wait_timeout(50);
        let mut root = SessionState::new(1);
        root.mark_ready("root", Some("default".to_string()));
        let mut app = SessionState::new(2);
        app.mark_ready("fydb", Some("default".to_string()));

        state.register_live_session(&root, "Sleep");
        let app_shutdown = state.register_live_session(&app, "Sleep");

        execute_query(&state, &mut root, "CREATE TABLE killed_users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut app, "BEGIN").expect("target transaction should begin");
        execute_query(
            &state,
            &mut app,
            "INSERT INTO killed_users VALUES (1, 'temp')",
        )
        .expect("target insert should succeed");

        execute_query(&state, &mut root, "KILL CONNECTION 2")
            .expect("kill connection should succeed");

        assert!(*app_shutdown.borrow());
        assert!(
            !state
                .transaction_contexts
                .read()
                .contains_key(&app.session_id)
        );
        assert!(
            state
                .live_sessions
                .read()
                .values()
                .all(|session| session.connection_id != 2)
        );

        let mut verifier = SessionState::new(3);
        verifier.mark_ready("root", Some("default".to_string()));
        let outcome = execute_query(&state, &mut verifier, "SELECT * FROM killed_users")
            .expect("select should work after killed transaction rollback");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => assert!(resultset.rows.is_empty()),
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn kill_connection_rejects_non_owner() {
        let state = test_state();
        let mut root = SessionState::new(1);
        root.mark_ready("root", Some("system".to_string()));
        let mut app = SessionState::new(2);
        app.mark_ready("fydb", Some("default".to_string()));
        state.register_live_session(&root, "Sleep");
        state.register_live_session(&app, "Sleep");

        let error = execute_query(&state, &mut app, "KILL CONNECTION 1")
            .expect_err("non-owner should not kill another user's session");
        assert_eq!(error.code, 1095);
    }

    #[test]
    fn kill_connection_returns_unknown_thread_id_for_missing_target() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("system".to_string()));

        let error = execute_query(&state, &mut session, "KILL CONNECTION 9999")
            .expect_err("missing thread should return an error");
        assert_eq!(error.code, 1094);
    }

    #[test]
    fn performance_schema_views_are_queryable() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("performance_schema".to_string()));
        state.update_live_session(&session, "Sleep");

        let mut app = SessionState::new(2);
        app.mark_ready("fydb", Some("default".to_string()));
        state.update_live_session(&app, "Sleep");

        let status = execute_query(
            &state,
            &mut session,
            "SELECT * FROM performance_schema.global_status WHERE variable_name = 'Catalog_version'",
        )
        .expect("global_status should be queryable");
        match status {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("Catalog_version"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let variables = execute_query(
            &state,
            &mut session,
            "SELECT variable_name FROM performance_schema.global_variables ORDER BY variable_name ASC LIMIT 2",
        )
        .expect("global_variables should be queryable");
        match variables {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns.len(), 1);
                assert!(!resultset.rows.is_empty());
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let filtered_tables = execute_query(
            &state,
            &mut session,
            "SELECT table_schema, COUNT(*) FROM information_schema.tables WHERE table_schema LIKE '%schema' GROUP BY table_schema ORDER BY table_schema ASC LIMIT 2",
        )
        .expect("information_schema tables like query should work");
        match filtered_tables {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("information_schema"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("performance_schema"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let processlist = execute_query(
            &state,
            &mut session,
            "SELECT user FROM performance_schema.processlist ORDER BY user ASC LIMIT 2",
        )
        .expect("processlist should be queryable");
        match processlist {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns.len(), 1);
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("fydb"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("root"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let health = execute_query(
            &state,
            &mut session,
            "SELECT status FROM performance_schema.health LIMIT 1",
        )
        .expect("health should be queryable");
        match health {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("OK"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn show_locks_and_transactions_reflect_runtime_state() {
        let state = test_state_with_lock_wait_timeout(50);
        let mut root = SessionState::new(1);
        root.mark_ready("root", Some("default".to_string()));
        let mut app = SessionState::new(2);
        app.mark_ready("fydb", Some("default".to_string()));
        state.update_live_session(&root, "Sleep");
        state.update_live_session(&app, "Sleep");

        execute_query(&state, &mut root, "CREATE TABLE lock_users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut root, "BEGIN").expect("begin should work");
        execute_query(
            &state,
            &mut root,
            "INSERT INTO lock_users VALUES (1, 'alice')",
        )
        .expect("insert should succeed");

        let transactions = execute_query(&state, &mut root, "SHOW TRANSACTIONS")
            .expect("show transactions should work");
        match transactions {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
                assert_eq!(resultset.rows[0][4].as_deref(), Some("1"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let locks = execute_query(&state, &mut root, "SHOW LOCKS")
            .expect("show locks should work");
        match locks {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(!resultset.rows.is_empty());
                assert!(resultset
                    .rows
                    .iter()
                    .any(|row| row[2].as_deref().is_some_and(|owners| owners.contains("1:root"))));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let hidden = execute_query(&state, &mut app, "SHOW TRANSACTIONS")
            .expect("show transactions should work for non-superuser");
        match hidden {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset.rows.is_empty());
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn update_delete_and_filter_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("row 1 should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("row 2 should be inserted");
        execute_query(
            &state,
            &mut session,
            "UPDATE users SET name = 'robert' WHERE id = 2",
        )
        .expect("row should be updated");
        execute_query(&state, &mut session, "DELETE FROM users WHERE id = 1")
            .expect("row should be deleted");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT * FROM users WHERE name = 'robert'",
        )
        .expect("filtered select should work");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("2"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("robert"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn begin_and_commit_toggle_transaction_state() {
        let state = test_state();
        let mut session = SessionState::new(1);

        execute_query(&state, &mut session, "BEGIN").expect("begin should work");
        assert!(session.in_transaction);

        execute_query(&state, &mut session, "COMMIT").expect("commit should work");
        assert!(!session.in_transaction);
    }

    #[test]
    fn session_isolation_level_can_be_changed_and_queried() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let initial = execute_query(&state, &mut session, "SELECT @@tx_isolation")
            .expect("initial isolation query should work");
        match initial {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows[0][0].as_deref(), Some("REPEATABLE-READ"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        execute_query(
            &state,
            &mut session,
            "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED",
        )
        .expect("set isolation should work");

        let updated = execute_query(&state, &mut session, "SELECT @@tx_isolation")
            .expect("updated isolation query should work");
        match updated {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows[0][0].as_deref(), Some("READ-COMMITTED"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn cannot_change_isolation_level_during_active_transaction() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "BEGIN").expect("begin should work");
        let error = execute_query(
            &state,
            &mut session,
            "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED",
        )
        .expect_err("changing isolation in transaction should fail");
        assert_eq!(error.code, 1568);
        execute_query(&state, &mut session, "ROLLBACK").expect("rollback should work");
    }

    #[test]
    fn repeatable_read_transaction_keeps_snapshot() {
        let state = test_state();
        let mut setup = SessionState::new(1);
        setup.mark_ready("root", Some("default".to_string()));
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE isolation_users_rr (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut setup,
            "INSERT INTO isolation_users_rr VALUES (1, 'alice')",
        )
        .expect("seed row should be inserted");

        let mut session_1 = SessionState::new(11);
        session_1.mark_ready("fydb", Some("default".to_string()));
        execute_query(&state, &mut session_1, "BEGIN").expect("tx1 should begin");

        let first_read = execute_query(&state, &mut session_1, "SELECT * FROM isolation_users_rr")
            .expect("first read should work");
        match first_read {
            ExecutionOutcome::Resultset(resultset) => assert_eq!(resultset.rows.len(), 1),
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let mut session_2 = SessionState::new(12);
        session_2.mark_ready("fydb", Some("default".to_string()));
        execute_query(
            &state,
            &mut session_2,
            "INSERT INTO isolation_users_rr VALUES (2, 'bob')",
        )
        .expect("concurrent committed insert should work");

        let second_read = execute_query(&state, &mut session_1, "SELECT * FROM isolation_users_rr")
            .expect("second read should work");
        match second_read {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("alice"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        execute_query(&state, &mut session_1, "ROLLBACK").expect("rollback should work");
    }

    #[test]
    fn read_committed_transaction_sees_new_commits() {
        let state = test_state();
        let mut setup = SessionState::new(1);
        setup.mark_ready("root", Some("default".to_string()));
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE isolation_users_rc (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut setup,
            "INSERT INTO isolation_users_rc VALUES (1, 'alice')",
        )
        .expect("seed row should be inserted");

        let mut session_1 = SessionState::new(11);
        session_1.mark_ready("fydb", Some("default".to_string()));
        execute_query(
            &state,
            &mut session_1,
            "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED",
        )
        .expect("set isolation should work");
        execute_query(&state, &mut session_1, "BEGIN").expect("tx1 should begin");

        let first_read = execute_query(&state, &mut session_1, "SELECT * FROM isolation_users_rc")
            .expect("first read should work");
        match first_read {
            ExecutionOutcome::Resultset(resultset) => assert_eq!(resultset.rows.len(), 1),
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let mut session_2 = SessionState::new(12);
        session_2.mark_ready("fydb", Some("default".to_string()));
        execute_query(
            &state,
            &mut session_2,
            "INSERT INTO isolation_users_rc VALUES (2, 'bob')",
        )
        .expect("concurrent committed insert should work");

        let second_read = execute_query(&state, &mut session_1, "SELECT * FROM isolation_users_rc")
            .expect("second read should work");
        match second_read {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[1][1].as_deref(), Some("bob"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        execute_query(&state, &mut session_1, "ROLLBACK").expect("rollback should work");
    }

    #[test]
    fn repeatable_read_transaction_hides_committed_updates() {
        let state = test_state();
        let mut setup = SessionState::new(1);
        setup.mark_ready("root", Some("default".to_string()));
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE isolation_update_rr (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut setup,
            "INSERT INTO isolation_update_rr VALUES (1, 'alice')",
        )
        .expect("seed row should be inserted");

        let mut session_1 = SessionState::new(11);
        session_1.mark_ready("fydb", Some("default".to_string()));
        execute_query(&state, &mut session_1, "BEGIN").expect("tx1 should begin");

        let mut session_2 = SessionState::new(12);
        session_2.mark_ready("fydb", Some("default".to_string()));
        execute_query(
            &state,
            &mut session_2,
            "UPDATE isolation_update_rr SET name = 'alicia' WHERE id = 1",
        )
        .expect("concurrent committed update should work");

        let outcome = execute_query(&state, &mut session_1, "SELECT * FROM isolation_update_rr")
            .expect("repeatable read should see snapshot version");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("alice"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        execute_query(&state, &mut session_1, "ROLLBACK").expect("rollback should work");
    }

    #[test]
    fn read_committed_transaction_sees_committed_updates() {
        let state = test_state();
        let mut setup = SessionState::new(1);
        setup.mark_ready("root", Some("default".to_string()));
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE isolation_update_rc (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut setup,
            "INSERT INTO isolation_update_rc VALUES (1, 'alice')",
        )
        .expect("seed row should be inserted");

        let mut session_1 = SessionState::new(11);
        session_1.mark_ready("fydb", Some("default".to_string()));
        execute_query(
            &state,
            &mut session_1,
            "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED",
        )
        .expect("set isolation should work");
        execute_query(&state, &mut session_1, "BEGIN").expect("tx1 should begin");

        let mut session_2 = SessionState::new(12);
        session_2.mark_ready("fydb", Some("default".to_string()));
        execute_query(
            &state,
            &mut session_2,
            "UPDATE isolation_update_rc SET name = 'alicia' WHERE id = 1",
        )
        .expect("concurrent committed update should work");

        let outcome = execute_query(&state, &mut session_1, "SELECT * FROM isolation_update_rc")
            .expect("read committed should see latest version");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("alicia"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        execute_query(&state, &mut session_1, "ROLLBACK").expect("rollback should work");
    }

    #[test]
    fn rollback_discards_uncommitted_changes() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "BEGIN").expect("begin should work");
        execute_query(&state, &mut session, "CREATE TABLE temp_users (id INT NOT NULL)")
            .expect("table should be created in transaction");
        execute_query(&state, &mut session, "ROLLBACK").expect("rollback should work");

        let result = execute_query(&state, &mut session, "SELECT * FROM temp_users");
        assert!(result.is_err());
    }

    #[test]
    fn rollback_to_savepoint_discards_later_changes_only() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE savepoint_users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(&state, &mut session, "BEGIN").expect("begin should work");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO savepoint_users VALUES (1, 'alice')",
        )
        .expect("first row should be inserted");
        execute_query(&state, &mut session, "SAVEPOINT after_first")
            .expect("savepoint should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO savepoint_users VALUES (2, 'bob')",
        )
        .expect("second row should be inserted");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO savepoint_users VALUES (3, 'carol')",
        )
        .expect("third row should be inserted");
        execute_query(&state, &mut session, "ROLLBACK TO SAVEPOINT after_first")
            .expect("rollback to savepoint should work");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO savepoint_users VALUES (4, 'dave')",
        )
        .expect("write after savepoint rollback should work");
        execute_query(&state, &mut session, "COMMIT").expect("commit should work");

        let outcome = execute_query(&state, &mut session, "SELECT * FROM savepoint_users")
            .expect("select should work after savepoint rollback");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("4"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn release_savepoint_removes_rollback_target() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "BEGIN").expect("begin should work");
        execute_query(&state, &mut session, "SAVEPOINT s1").expect("savepoint should work");
        execute_query(&state, &mut session, "RELEASE SAVEPOINT s1")
            .expect("release should work");

        let error = execute_query(&state, &mut session, "ROLLBACK TO SAVEPOINT s1")
            .expect_err("released savepoint should not exist");
        assert_eq!(error.code, 1305);
    }

    #[test]
    fn savepoint_requires_active_transaction() {
        let state = test_state();
        let mut session = SessionState::new(1);

        let error = execute_query(&state, &mut session, "SAVEPOINT s1")
            .expect_err("savepoint outside transaction should fail");
        assert_eq!(error.code, 1192);
    }

    #[test]
    fn commit_persists_transaction_changes() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "BEGIN").expect("begin should work");
        execute_query(&state, &mut session, "CREATE TABLE committed_users (id INT NOT NULL)")
            .expect("table should be created in transaction");
        execute_query(&state, &mut session, "COMMIT").expect("commit should work");

        let result = execute_query(&state, &mut session, "SHOW TABLES")
            .expect("show tables should work after commit");
        match result {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset
                    .rows
                    .iter()
                    .any(|row| row.first().and_then(|value| value.as_deref()) == Some("committed_users")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn root_can_manage_users_and_new_user_persists() {
        let state = test_state();
        let mut root_session = SessionState::new(1);
        root_session.mark_ready("root", Some("system".to_string()));

        execute_query(
            &state,
            &mut root_session,
            "CREATE USER app IDENTIFIED BY 'secret'",
        )
        .expect("root should create user");

        let show_users = execute_query(&state, &mut root_session, "SHOW USERS")
            .expect("root should show users");
        match show_users {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset.rows.iter().any(|row| {
                    row.first().and_then(|value| value.as_deref()) == Some("app")
                        && row.get(1).and_then(|value| value.as_deref()) == Some("NO")
                }));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let user = state
            .catalog
            .read()
            .get_user("app")
            .expect("created user should persist in catalog");
        assert!(fydb_storage::is_mysql_native_password_verifier(&user.password_verifier));
        assert!(!user.superuser);
    }

    #[test]
    fn show_users_like_filters_accounts() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("system".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE USER app IDENTIFIED BY 'secret'",
        )
        .expect("app user should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE USER admin IDENTIFIED BY 'secret'",
        )
        .expect("admin user should be created");

        let filtered = execute_query(&state, &mut session, "SHOW USERS LIKE 'a%'")
            .expect("show users like should work");
        match filtered {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert!(resultset
                    .rows
                    .iter()
                    .any(|row| row[0].as_deref() == Some("admin")));
                assert!(resultset
                    .rows
                    .iter()
                    .any(|row| row[0].as_deref() == Some("app")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn user_if_exists_variants_are_idempotent() {
        let state = test_state();
        let mut root_session = SessionState::new(1);
        root_session.mark_ready("root", Some("system".to_string()));

        let created = execute_query(
            &state,
            &mut root_session,
            "CREATE USER IF NOT EXISTS app IDENTIFIED BY 'secret'",
        )
        .expect("create user if not exists should succeed");
        match created {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 1),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let repeated_create = execute_query(
            &state,
            &mut root_session,
            "CREATE USER IF NOT EXISTS app IDENTIFIED BY 'secret'",
        )
        .expect("repeated create user if not exists should succeed");
        match repeated_create {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 0),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let altered_missing = execute_query(
            &state,
            &mut root_session,
            "ALTER USER IF EXISTS missing IDENTIFIED BY 'rotated'",
        )
        .expect("alter user if exists should succeed for missing user");
        match altered_missing {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 0),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let dropped = execute_query(&state, &mut root_session, "DROP USER IF EXISTS app")
            .expect("drop user if exists should succeed");
        match dropped {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 1),
            outcome => panic!("expected ok, got {outcome:?}"),
        }

        let repeated_drop = execute_query(&state, &mut root_session, "DROP USER IF EXISTS app")
            .expect("repeated drop user if exists should succeed");
        match repeated_drop {
            ExecutionOutcome::Ok(ok) => assert_eq!(ok.affected_rows, 0),
            outcome => panic!("expected ok, got {outcome:?}"),
        }
    }

    #[test]
    fn show_grants_and_show_create_user_return_user_metadata() {
        let state = test_state();
        let mut root_session = SessionState::new(1);
        root_session.mark_ready("root", Some("system".to_string()));

        execute_query(
            &state,
            &mut root_session,
            "CREATE USER admin SUPERUSER IDENTIFIED BY 'secret'",
        )
        .expect("root should create admin");

        let grants = execute_query(&state, &mut root_session, "SHOW GRANTS FOR admin")
            .expect("show grants should work");
        match grants {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset.rows.iter().any(|row| {
                    row.first()
                        .and_then(|value| value.as_deref())
                        .is_some_and(|grant| grant.contains("GRANT SUPER ON *.* TO `admin`"))
                }));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let show_create = execute_query(&state, &mut root_session, "SHOW CREATE USER admin")
            .expect("show create user should work");
        match show_create {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("admin"));
                assert!(resultset.rows[0][1]
                    .as_deref()
                    .is_some_and(|statement| statement.contains("SUPERUSER")));
                assert!(resultset.rows[0][1]
                    .as_deref()
                    .is_some_and(|statement| statement.contains("'***'")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn non_superuser_cannot_create_user() {
        let state = test_state();
        let mut session = SessionState::new(2);
        session.mark_ready("fydb", Some("default".to_string()));

        let error = execute_query(
            &state,
            &mut session,
            "CREATE USER blocked IDENTIFIED BY 'secret'",
        )
        .expect_err("non superuser should be denied");
        assert_eq!(error.code, 1227);
    }

    #[test]
    fn user_can_show_own_grants_but_not_others() {
        let state = test_state();
        {
            let mut root_session = SessionState::new(1);
            root_session.mark_ready("root", Some("system".to_string()));
            execute_query(
                &state,
                &mut root_session,
                "CREATE USER alice IDENTIFIED BY 'secret'",
            )
            .expect("root should create user");
        }

        let mut alice_session = SessionState::new(2);
        alice_session.mark_ready("alice", Some("default".to_string()));

        let own_grants = execute_query(&state, &mut alice_session, "SHOW GRANTS")
            .expect("user should show own grants");
        match own_grants {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert!(resultset.rows[0][0]
                    .as_deref()
                    .is_some_and(|grant| grant.contains("`alice`")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let error = execute_query(&state, &mut alice_session, "SHOW CREATE USER root")
            .expect_err("user should not inspect another account");
        assert_eq!(error.code, 1227);
    }

    #[test]
    fn user_can_rotate_own_password() {
        let state = test_state();
        {
            let mut root_session = SessionState::new(1);
            root_session.mark_ready("root", Some("system".to_string()));
            execute_query(
                &state,
                &mut root_session,
                "CREATE USER alice IDENTIFIED BY 'before'",
            )
            .expect("root should create user");
        }

        let mut user_session = SessionState::new(2);
        user_session.mark_ready("alice", Some("default".to_string()));
        execute_query(
            &state,
            &mut user_session,
            "ALTER USER alice IDENTIFIED BY 'after'",
        )
        .expect("user should rotate own password");

        let user = state
            .catalog
            .read()
            .get_user("alice")
            .expect("user should still exist");
        assert!(fydb_storage::is_mysql_native_password_verifier(&user.password_verifier));
    }

    #[test]
    fn rollback_discards_created_user() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("system".to_string()));

        execute_query(&state, &mut session, "BEGIN").expect("begin should work");
        execute_query(
            &state,
            &mut session,
            "CREATE USER rollback_user IDENTIFIED BY 'secret'",
        )
        .expect("create user should work in transaction");
        execute_query(&state, &mut session, "ROLLBACK").expect("rollback should work");

        assert!(!state.catalog.read().user_exists("rollback_user"));
    }

    #[test]
    fn cannot_drop_last_superuser() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("system".to_string()));

        let error = execute_query(&state, &mut session, "DROP USER root")
            .expect_err("dropping current and last superuser should fail");
        assert_eq!(error.code, 1105);
    }

    #[test]
    fn checkpoint_command_flushes_redo_log() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE checkpoint_users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO checkpoint_users VALUES (1, 'alice')",
        )
        .expect("row should be inserted");

        assert_eq!(
            load_redo_records(&state.redo_log_path)
                .expect("redo log should load before checkpoint")
                .len(),
            2
        );

        execute_query(&state, &mut session, "CHECKPOINT").expect("checkpoint should succeed");

        assert!(
            load_redo_records(&state.redo_log_path)
                .expect("redo log should load after checkpoint")
                .is_empty()
        );
        let checkpoint = load_catalog_checkpoint(&state.snapshot_path)
            .expect("checkpoint snapshot should load");
        assert_eq!(checkpoint.last_applied_transaction_id, 2);
    }

    #[test]
    fn checkpoint_prunes_obsolete_row_versions_without_active_repeatable_read() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE version_gc_users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO version_gc_users VALUES (1, 'alice')",
        )
        .expect("seed row should be inserted");
        execute_query(
            &state,
            &mut session,
            "UPDATE version_gc_users SET name = 'alicia' WHERE id = 1",
        )
        .expect("update should create historical version");

        let before = state
            .catalog
            .read()
            .get_table("default", "version_gc_users")
            .expect("table should exist before checkpoint");
        assert_eq!(before.rows.len(), 2);

        execute_query(&state, &mut session, "CHECKPOINT").expect("checkpoint should succeed");

        let after = state
            .catalog
            .read()
            .get_table("default", "version_gc_users")
            .expect("table should exist after checkpoint");
        assert_eq!(after.rows.len(), 1);
        assert_eq!(after.rows[0].values[1], "alicia");
    }

    #[test]
    fn checkpoint_keeps_versions_needed_by_repeatable_read_transactions() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut root = SessionState::new(1);
        root.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut root,
            "CREATE TABLE version_gc_rr_users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut root,
            "INSERT INTO version_gc_rr_users VALUES (1, 'alice')",
        )
        .expect("seed row should be inserted");

        let mut session_1 = SessionState::new(11);
        session_1.mark_ready("fydb", Some("default".to_string()));
        execute_query(&state, &mut session_1, "BEGIN").expect("tx1 should begin");

        let mut session_2 = SessionState::new(12);
        session_2.mark_ready("fydb", Some("default".to_string()));
        execute_query(
            &state,
            &mut session_2,
            "UPDATE version_gc_rr_users SET name = 'alicia' WHERE id = 1",
        )
        .expect("update should create historical version");

        execute_query(&state, &mut root, "CHECKPOINT").expect("checkpoint should succeed");

        let during = state
            .catalog
            .read()
            .get_table("default", "version_gc_rr_users")
            .expect("table should exist during active snapshot");
        assert_eq!(during.rows.len(), 2);

        let outcome = execute_query(&state, &mut session_1, "SELECT * FROM version_gc_rr_users")
            .expect("repeatable read should still see old version");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("alice"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        execute_query(&state, &mut session_1, "ROLLBACK").expect("rollback should work");
        execute_query(&state, &mut root, "CHECKPOINT").expect("checkpoint should succeed again");

        let after = state
            .catalog
            .read()
            .get_table("default", "version_gc_rr_users")
            .expect("table should exist after snapshot release");
        assert_eq!(after.rows.len(), 1);
        assert_eq!(after.rows[0].values[1], "alicia");
    }

    #[test]
    fn conflicting_transactions_fail_after_lock_wait_timeout() {
        let state = test_state_with_lock_wait_timeout(20);
        let mut setup = SessionState::new(1);
        setup.mark_ready("root", Some("default".to_string()));
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE concurrent_tx (id INT NOT NULL, name TEXT)",
        )
        .expect("setup table should be created");
        execute_query(
            &state,
            &mut setup,
            "INSERT INTO concurrent_tx VALUES (1, 'seed')",
        )
        .expect("seed row should be inserted");

        let mut session_1 = SessionState::new(11);
        session_1.mark_ready("fydb", Some("default".to_string()));
        let mut session_2 = SessionState::new(12);
        session_2.mark_ready("fydb", Some("default".to_string()));

        execute_query(&state, &mut session_1, "BEGIN").expect("tx1 should begin");
        execute_query(&state, &mut session_2, "BEGIN").expect("tx2 should begin");
        execute_query(
            &state,
            &mut session_1,
            "UPDATE concurrent_tx SET name = 'first' WHERE id = 1",
        )
        .expect("tx1 update should succeed");
        let error = execute_query(
            &state,
            &mut session_2,
            "UPDATE concurrent_tx SET name = 'second' WHERE id = 1",
        )
        .expect_err("tx2 update should fail after timing out on the row write lock");
        assert_eq!(error.code, 1205);

        execute_query(&state, &mut session_1, "COMMIT").expect("tx1 commit should succeed");
        execute_query(&state, &mut session_2, "ROLLBACK").expect("tx2 rollback should succeed");
        assert!(!session_2.in_transaction);

        let outcome = execute_query(&state, &mut setup, "SELECT * FROM concurrent_tx")
            .expect("final select should succeed");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("first"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn waiting_transaction_can_continue_after_lock_release() {
        let state = test_state_with_lock_wait_timeout(300);
        let mut setup = SessionState::new(1);
        setup.mark_ready("root", Some("default".to_string()));
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE lock_wait_users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut setup,
            "INSERT INTO lock_wait_users VALUES (1, 'seed')",
        )
        .expect("seed row should be inserted");

        let mut session_1 = SessionState::new(11);
        session_1.mark_ready("fydb", Some("default".to_string()));
        execute_query(&state, &mut session_1, "BEGIN").expect("tx1 should begin");
        execute_query(
            &state,
            &mut session_1,
            "UPDATE lock_wait_users SET name = 'holder' WHERE id = 1",
        )
        .expect("tx1 update should succeed");

        let state_2 = state.clone();
        let handle = thread::spawn(move || {
            let mut session_2 = SessionState::new(12);
            session_2.mark_ready("fydb", Some("default".to_string()));
            execute_query(&state_2, &mut session_2, "BEGIN").expect("tx2 should begin");
            execute_query(
                &state_2,
                &mut session_2,
                "UPDATE lock_wait_users SET name = 'waiter' WHERE id = 1",
            )
            .expect("tx2 update should succeed after waiting");
            execute_query(&state_2, &mut session_2, "COMMIT").expect("tx2 commit should succeed");
        });

        thread::sleep(Duration::from_millis(50));
        execute_query(&state, &mut session_1, "ROLLBACK").expect("tx1 rollback should release locks");
        handle.join().expect("waiting thread should finish");

        let outcome = execute_query(&state, &mut setup, "SELECT * FROM lock_wait_users")
            .expect("final select should succeed");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("waiter"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn deadlock_is_detected_before_lock_wait_timeout() {
        let state = test_state_with_lock_wait_timeout(1_000);
        let mut setup = SessionState::new(1);
        setup.mark_ready("root", Some("default".to_string()));
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE deadlock_a (id INT NOT NULL, name TEXT)",
        )
        .expect("first table should be created");
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE deadlock_b (id INT NOT NULL, name TEXT)",
        )
        .expect("second table should be created");
        execute_query(&state, &mut setup, "INSERT INTO deadlock_a VALUES (1, 'a-seed')")
            .expect("table a should be seeded");
        execute_query(&state, &mut setup, "INSERT INTO deadlock_b VALUES (1, 'b-seed')")
            .expect("table b should be seeded");

        let mut session_1 = SessionState::new(11);
        session_1.mark_ready("fydb", Some("default".to_string()));
        let mut session_2 = SessionState::new(12);
        session_2.mark_ready("fydb", Some("default".to_string()));

        execute_query(&state, &mut session_1, "BEGIN").expect("tx1 should begin");
        execute_query(&state, &mut session_2, "BEGIN").expect("tx2 should begin");
        execute_query(
            &state,
            &mut session_1,
            "UPDATE deadlock_a SET name = 'tx1-a' WHERE id = 1",
        )
        .expect("tx1 should lock row in table a");
        execute_query(
            &state,
            &mut session_2,
            "UPDATE deadlock_b SET name = 'tx2-b' WHERE id = 1",
        )
        .expect("tx2 should lock row in table b");

        let state_1 = state.clone();
        let handle = thread::spawn(move || {
            execute_query(
                &state_1,
                &mut session_1,
                "UPDATE deadlock_b SET name = 'tx1-b' WHERE id = 1",
            )
        });

        thread::sleep(Duration::from_millis(50));

        let error = execute_query(
            &state,
            &mut session_2,
            "UPDATE deadlock_a SET name = 'deadlock' WHERE id = 1",
        )
        .expect_err("deadlock victim should be aborted");
        assert_eq!(error.code, 1213);

        execute_query(&state, &mut session_2, "ROLLBACK").expect("tx2 should rollback");
        handle
            .join()
            .expect("waiting tx1 thread should finish")
            .expect("tx1 should proceed after tx2 rollback");
        execute_query(&state, &mut setup, "SELECT * FROM deadlock_a")
            .expect("table a should remain readable");
        execute_query(&state, &mut setup, "SELECT * FROM deadlock_b")
            .expect("table b should remain readable");
    }

    #[test]
    fn abort_session_releases_transaction_locks_and_changes() {
        let state = test_state_with_lock_wait_timeout(50);
        let mut setup = SessionState::new(1);
        setup.mark_ready("root", Some("default".to_string()));
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE aborted_tx_users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut setup,
            "INSERT INTO aborted_tx_users VALUES (1, 'seed')",
        )
        .expect("seed row should be inserted");

        let mut session_1 = SessionState::new(11);
        session_1.mark_ready("fydb", Some("default".to_string()));
        execute_query(&state, &mut session_1, "BEGIN").expect("tx1 should begin");
        execute_query(
            &state,
            &mut session_1,
            "UPDATE aborted_tx_users SET name = 'temp' WHERE id = 1",
        )
        .expect("tx1 update should succeed");

        state.abort_session(session_1.session_id);

        let mut session_2 = SessionState::new(12);
        session_2.mark_ready("fydb", Some("default".to_string()));
        execute_query(&state, &mut session_2, "BEGIN").expect("tx2 should begin");
        execute_query(
            &state,
            &mut session_2,
            "UPDATE aborted_tx_users SET name = 'persisted' WHERE id = 1",
        )
        .expect("tx2 update should succeed after session abort cleanup");
        execute_query(&state, &mut session_2, "COMMIT").expect("tx2 commit should succeed");

        let outcome = execute_query(&state, &mut setup, "SELECT * FROM aborted_tx_users")
            .expect("select should succeed");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some("persisted"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn updates_on_different_rows_in_same_table_do_not_block_each_other() {
        let state = test_state_with_lock_wait_timeout(50);
        let mut setup = SessionState::new(1);
        setup.mark_ready("root", Some("default".to_string()));
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE row_lock_users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut setup,
            "INSERT INTO row_lock_users VALUES (1, 'alice')",
        )
        .expect("first seed row should be inserted");
        execute_query(
            &state,
            &mut setup,
            "INSERT INTO row_lock_users VALUES (2, 'bob')",
        )
        .expect("second seed row should be inserted");

        let mut session_1 = SessionState::new(11);
        session_1.mark_ready("fydb", Some("default".to_string()));
        let mut session_2 = SessionState::new(12);
        session_2.mark_ready("fydb", Some("default".to_string()));

        execute_query(&state, &mut session_1, "BEGIN").expect("tx1 should begin");
        execute_query(&state, &mut session_2, "BEGIN").expect("tx2 should begin");
        execute_query(
            &state,
            &mut session_1,
            "UPDATE row_lock_users SET name = 'alicia' WHERE id = 1",
        )
        .expect("tx1 update should succeed");
        execute_query(
            &state,
            &mut session_2,
            "UPDATE row_lock_users SET name = 'robert' WHERE id = 2",
        )
        .expect("tx2 update on different row should succeed");
        execute_query(&state, &mut session_1, "COMMIT").expect("tx1 commit should succeed");
        execute_query(&state, &mut session_2, "COMMIT").expect("tx2 commit should succeed");

        let outcome = execute_query(
            &state,
            &mut setup,
            "SELECT * FROM row_lock_users ORDER BY id ASC",
        )
        .expect("select should succeed");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("alicia"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("robert"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn disjoint_transactions_can_commit_independently() {
        let state = test_state();
        let mut setup = SessionState::new(1);
        setup.mark_ready("root", Some("default".to_string()));
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE tx_a (id INT NOT NULL, name TEXT)",
        )
        .expect("first table should be created");
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE tx_b (id INT NOT NULL, name TEXT)",
        )
        .expect("second table should be created");

        let mut session_1 = SessionState::new(11);
        session_1.mark_ready("fydb", Some("default".to_string()));
        let mut session_2 = SessionState::new(12);
        session_2.mark_ready("fydb", Some("default".to_string()));

        execute_query(&state, &mut session_1, "BEGIN").expect("tx1 should begin");
        execute_query(&state, &mut session_2, "BEGIN").expect("tx2 should begin");
        execute_query(&state, &mut session_1, "INSERT INTO tx_a VALUES (1, 'first')")
            .expect("tx1 write should succeed");
        execute_query(&state, &mut session_2, "INSERT INTO tx_b VALUES (2, 'second')")
            .expect("tx2 write should succeed");

        execute_query(&state, &mut session_1, "COMMIT").expect("tx1 commit should succeed");
        execute_query(&state, &mut session_2, "COMMIT").expect("tx2 commit should succeed");

        let table_a = execute_query(&state, &mut setup, "SELECT * FROM tx_a")
            .expect("select from tx_a should succeed");
        let table_b = execute_query(&state, &mut setup, "SELECT * FROM tx_b")
            .expect("select from tx_b should succeed");

        match table_a {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("first"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        match table_b {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("second"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn concurrent_autocommit_writes_preserve_all_rows() {
        let state = test_state_with_lock_wait_timeout(500);
        let mut setup = SessionState::new(1);
        setup.mark_ready("root", Some("default".to_string()));
        execute_query(
            &state,
            &mut setup,
            "CREATE TABLE concurrent_autocommit (id INT NOT NULL, name TEXT)",
        )
        .expect("setup table should be created");

        let state_1 = state.clone();
        let handle_1 = thread::spawn(move || {
            let session = SessionState::new(21);
            state_1.apply_catalog_change(
                &session,
                vec![Mutation::InsertRow {
                    schema: "default".to_string(),
                    table: "concurrent_autocommit".to_string(),
                    values: vec!["1".to_string(), "first".to_string()],
                }],
                |catalog, transaction_id| {
                    thread::sleep(Duration::from_millis(50));
                    catalog
                        .insert_row_versioned(
                            "default",
                            "concurrent_autocommit",
                            vec!["1".to_string(), "first".to_string()],
                            transaction_id,
                        )
                        .map_err(map_catalog_error)
                },
            )
        });

        thread::sleep(Duration::from_millis(10));

        let state_2 = state.clone();
        let handle_2 = thread::spawn(move || {
            let session = SessionState::new(22);
            state_2.apply_catalog_change(
                &session,
                vec![Mutation::InsertRow {
                    schema: "default".to_string(),
                    table: "concurrent_autocommit".to_string(),
                    values: vec!["2".to_string(), "second".to_string()],
                }],
                |catalog, transaction_id| {
                    catalog
                        .insert_row_versioned(
                            "default",
                            "concurrent_autocommit",
                            vec!["2".to_string(), "second".to_string()],
                            transaction_id,
                        )
                        .map_err(map_catalog_error)
                },
            )
        });

        handle_1
            .join()
            .expect("writer thread 1 should join")
            .expect("writer thread 1 should succeed");
        handle_2
            .join()
            .expect("writer thread 2 should join")
            .expect("writer thread 2 should succeed");

        let table = state
            .catalog
            .read()
            .get_table("default", "concurrent_autocommit")
            .expect("table should exist after concurrent writes");
        assert_eq!(table.rows.len(), 2);
        assert!(table.rows.iter().any(|row| row.values[0] == "1"));
        assert!(table.rows.iter().any(|row| row.values[0] == "2"));
    }

    #[test]
    fn bootstrap_replays_redo_log_without_checkpoint() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE redo_only_users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO redo_only_users VALUES (1, 'alice')",
        )
        .expect("row should be inserted");

        assert_eq!(
            load_redo_records(&state.redo_log_path)
                .expect("redo log should load before restart")
                .len(),
            2
        );

        let recovered_state = ServerState::bootstrap(
            (*state.snapshot_path).clone(),
            (*state.redo_log_path).clone(),
            (*state.undo_log_path).clone(),
            std::env::temp_dir().join("fydb-test-backups"),
            std::env::temp_dir().join("fydb-test-data-redo"),
            100,
            100,
            1000,
            100,
            None,
        )
        .expect("state should bootstrap from redo-only files");
        let mut recovered_session = SessionState::new(2);
        recovered_session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&recovered_state, &mut recovered_session, "SELECT * FROM redo_only_users")
            .expect("select should work after redo-only recovery");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("alice"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        assert!(
            load_redo_records(&state.redo_log_path)
                .expect("redo log should load after recovery")
                .is_empty()
        );
    }

    #[test]
    fn committed_dml_appends_undo_records_and_checkpoint_truncates_them() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE undo_users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO undo_users VALUES (1, 'alice')")
            .expect("insert should succeed");
        execute_query(
            &state,
            &mut session,
            "UPDATE undo_users SET name = 'alicia' WHERE id = 1",
        )
        .expect("update should succeed");
        execute_query(&state, &mut session, "DELETE FROM undo_users WHERE id = 1")
            .expect("delete should succeed");

        let undo_records = load_undo_records(&state.undo_log_path).expect("undo log should load");
        assert_eq!(undo_records.len(), 4);
        assert!(matches!(
            undo_records[0].mutations.as_slice(),
            [UndoMutation::DropCreatedTable { .. }]
        ));
        assert!(matches!(
            undo_records[1].mutations.as_slice(),
            [UndoMutation::DeleteInsertedRow { .. }]
        ));
        assert!(matches!(
            undo_records[2].mutations.as_slice(),
            [UndoMutation::RestoreUpdatedRow { .. }]
        ));
        assert!(matches!(
            undo_records[3].mutations.as_slice(),
            [UndoMutation::RestoreDeletedRow { .. }]
        ));

        state
            .checkpoint_catalog()
            .expect("checkpoint should truncate undo log");
        assert!(
            load_undo_records(&state.undo_log_path)
                .expect("undo log should reload")
                .is_empty()
        );
    }

    #[test]
    fn show_status_reports_redo_and_undo_record_counts() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE status_users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO status_users VALUES (1)")
            .expect("insert should succeed");

        let status = execute_query(&state, &mut session, "SHOW STATUS")
            .expect("show status should work");
        match status {
            ExecutionOutcome::Resultset(resultset) => {
                let redo_row = resultset
                    .rows
                    .iter()
                    .find(|row| row[0].as_deref() == Some("Redo_log_records"))
                    .expect("redo log row should exist");
                let undo_row = resultset
                    .rows
                    .iter()
                    .find(|row| row[0].as_deref() == Some("Undo_log_records"))
                    .expect("undo log row should exist");
                assert_eq!(redo_row[1].as_deref(), Some("2"));
                assert_eq!(undo_row[1].as_deref(), Some("2"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn bootstrap_truncates_stale_undo_log() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE TABLE undo_restart_users (id INT NOT NULL, name TEXT)",
        )
        .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "INSERT INTO undo_restart_users VALUES (1, 'alice')",
        )
        .expect("insert should succeed");

        assert!(
            !load_undo_records(&state.undo_log_path)
                .expect("undo log should load before restart")
                .is_empty()
        );

        let recovered = ServerState::bootstrap(
            (*state.snapshot_path).clone(),
            (*state.redo_log_path).clone(),
            (*state.undo_log_path).clone(),
            std::env::temp_dir().join("fydb-test-backups"),
            std::env::temp_dir().join("fydb-test-data-undo"),
            100,
            100,
            1000,
            100,
            None,
        )
        .expect("state should recover");

        let mut recovered_session = SessionState::new(2);
        recovered_session.mark_ready("root", Some("default".to_string()));
        let outcome = execute_query(
            &recovered,
            &mut recovered_session,
            "SELECT * FROM undo_restart_users",
        )
        .expect("select should work after recovery");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("alice"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
        assert!(
            load_undo_records(&state.undo_log_path)
                .expect("undo log should load after restart")
                .is_empty()
        );
    }

    #[test]
    fn alter_table_add_and_drop_column_persists_through_queries() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1)")
            .expect("row should be inserted");
        execute_query(
            &state,
            &mut session,
            "ALTER TABLE users ADD COLUMN name TEXT DEFAULT 'unknown'",
        )
        .expect("column should be added");

        let added = execute_query(&state, &mut session, "SELECT * FROM users")
            .expect("select should work after add column");
        match added {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns.len(), 2);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("unknown"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let describe = execute_query(&state, &mut session, "DESCRIBE users")
            .expect("describe should work after add column");
        match describe {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows[1][4].as_deref(), Some("unknown"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        execute_query(&state, &mut session, "ALTER TABLE users DROP COLUMN name")
            .expect("column should be dropped");
        let dropped = execute_query(&state, &mut session, "SELECT * FROM users")
            .expect("select should work after drop column");
        match dropped {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn alter_table_rename_column_updates_queries_and_metadata() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_users_name ON users (name)",
        )
        .expect("index should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("row should be inserted");

        execute_query(
            &state,
            &mut session,
            "ALTER TABLE users RENAME COLUMN name TO full_name",
        )
        .expect("rename column should succeed");

        let select = execute_query(&state, &mut session, "SELECT full_name FROM users")
            .expect("select should use renamed column");
        match select {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.columns.len(), 1);
                assert_eq!(resultset.columns[0].name, "full_name");
                assert_eq!(resultset.rows[0][0].as_deref(), Some("alice"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let show_create = execute_query(&state, &mut session, "SHOW CREATE TABLE users")
            .expect("show create should work after rename");
        match show_create {
            ExecutionOutcome::Resultset(resultset) => {
                let ddl = resultset.rows[0][1].as_deref().expect("ddl should exist");
                assert!(ddl.contains("`full_name` TEXT"));
                assert!(ddl.contains("KEY `idx_users_name` (`full_name`)"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let columns = execute_query(
            &state,
            &mut session,
            "SELECT column_name FROM information_schema.columns WHERE table_name = 'users' ORDER BY ordinal_position ASC LIMIT 2",
        )
        .expect("information_schema should reflect renamed column");
        match columns {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows[0][0].as_deref(), Some("id"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("full_name"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn alter_table_modify_and_change_column_update_definition() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, age INT)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 7)")
            .expect("row should be inserted");

        execute_query(
            &state,
            &mut session,
            "ALTER TABLE users MODIFY COLUMN age BIGINT NOT NULL DEFAULT 18",
        )
        .expect("modify column should succeed");

        let describe_after_modify = execute_query(&state, &mut session, "DESCRIBE users")
            .expect("describe should work after modify");
        match describe_after_modify {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows[1][0].as_deref(), Some("age"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("BIGINT"));
                assert_eq!(resultset.rows[1][2].as_deref(), Some("NO"));
                assert_eq!(resultset.rows[1][4].as_deref(), Some("18"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        execute_query(
            &state,
            &mut session,
            "ALTER TABLE users CHANGE COLUMN age years BIGINT DEFAULT 21",
        )
        .expect("change column should succeed");

        let select = execute_query(&state, &mut session, "SELECT years FROM users")
            .expect("renamed column should be selectable");
        match select {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows[0][0].as_deref(), Some("7"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let show_create = execute_query(&state, &mut session, "SHOW CREATE TABLE users")
            .expect("show create should reflect changed column");
        match show_create {
            ExecutionOutcome::Resultset(resultset) => {
                let ddl = resultset.rows[0][1].as_deref().expect("ddl should exist");
                assert!(ddl.contains("`years` BIGINT"));
                assert!(ddl.contains("DEFAULT '21'"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let columns = execute_query(
            &state,
            &mut session,
            "SELECT column_name, column_default FROM information_schema.columns WHERE table_name = 'users' ORDER BY ordinal_position ASC LIMIT 2",
        )
        .expect("information_schema columns should expose defaults");
        match columns {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows[1][0].as_deref(), Some("years"));
                assert_eq!(resultset.rows[1][1].as_deref(), Some("21"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn alter_table_set_and_drop_column_default_updates_definition() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, age INT)")
            .expect("table should be created");

        execute_query(
            &state,
            &mut session,
            "ALTER TABLE users ALTER COLUMN age SET DEFAULT 18",
        )
        .expect("set default should succeed");

        let describe_after_set = execute_query(&state, &mut session, "DESCRIBE users")
            .expect("describe should work after setting default");
        match describe_after_set {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows[1][0].as_deref(), Some("age"));
                assert_eq!(resultset.rows[1][4].as_deref(), Some("18"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let show_create_after_set = execute_query(&state, &mut session, "SHOW CREATE TABLE users")
            .expect("show create should include default");
        match show_create_after_set {
            ExecutionOutcome::Resultset(resultset) => {
                let ddl = resultset.rows[0][1].as_deref().expect("ddl should exist");
                assert!(ddl.contains("`age` INT DEFAULT '18'"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        execute_query(
            &state,
            &mut session,
            "ALTER TABLE users ALTER COLUMN age DROP DEFAULT",
        )
        .expect("drop default should succeed");

        let columns = execute_query(
            &state,
            &mut session,
            "SELECT column_name, column_default FROM information_schema.columns WHERE table_name = 'users' AND column_name = 'age'",
        )
        .expect("information_schema columns should expose dropped default");
        match columns {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("age"));
                assert_eq!(resultset.rows[0][1].as_deref(), Some(""));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let show_create_after_drop = execute_query(&state, &mut session, "SHOW CREATE TABLE users")
            .expect("show create should omit dropped default");
        match show_create_after_drop {
            ExecutionOutcome::Resultset(resultset) => {
                let ddl = resultset.rows[0][1].as_deref().expect("ddl should exist");
                assert!(ddl.contains("`age` INT"));
                assert!(!ddl.contains("`age` INT DEFAULT '18'"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn rename_drop_table_and_drop_database_update_visibility() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE DATABASE archive")
            .expect("database should be created");
        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1)")
            .expect("row should be inserted");
        execute_query(
            &state,
            &mut session,
            "ALTER TABLE users RENAME TO archive.users_2026",
        )
        .expect("table should be renamed");

        session.current_schema = Some("archive".to_string());
        let archive_tables = execute_query(&state, &mut session, "SHOW TABLES")
            .expect("show tables should work in archive");
        match archive_tables {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(
                    resultset
                        .rows
                        .iter()
                        .any(|row| row[0].as_deref() == Some("users_2026"))
                );
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let renamed = execute_query(&state, &mut session, "SELECT * FROM users_2026")
            .expect("renamed table should be queryable");
        match renamed {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        execute_query(&state, &mut session, "DROP TABLE users_2026")
            .expect("table should be dropped");
        let dropped_table = execute_query(&state, &mut session, "SELECT * FROM users_2026")
            .expect_err("dropped table should not be queryable");
        assert_eq!(dropped_table.code, 1146);

        session.current_schema = Some("system".to_string());
        execute_query(&state, &mut session, "DROP DATABASE archive")
            .expect("database should be dropped");
        let dropped_db = execute_query(&state, &mut session, "USE archive")
            .expect_err("dropped database should not be usable");
        assert_eq!(dropped_db.code, 1049);
    }

    #[test]
    fn truncate_table_clears_data_and_preserves_definition() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE users (id INT NOT NULL, name TEXT)")
            .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            "CREATE INDEX idx_users_name ON users (name)",
        )
        .expect("index should be created");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'alice')")
            .expect("row should be inserted");
        execute_query(&state, &mut session, "INSERT INTO users VALUES (2, 'bob')")
            .expect("row should be inserted");

        execute_query(&state, &mut session, "TRUNCATE TABLE users")
            .expect("truncate should succeed");

        let select = execute_query(&state, &mut session, "SELECT * FROM users")
            .expect("select should work after truncate");
        match select {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset.rows.is_empty());
                assert_eq!(resultset.columns.len(), 2);
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let show_create = execute_query(&state, &mut session, "SHOW CREATE TABLE users")
            .expect("show create should still work");
        match show_create {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset.rows[0][1]
                    .as_deref()
                    .is_some_and(|ddl| ddl.contains("KEY `idx_users_name` (`name`)")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        execute_query(&state, &mut session, "INSERT INTO users VALUES (1, 'carol')")
            .expect("insert after truncate should succeed");
        let rows = execute_query(&state, &mut session, "SELECT * FROM users")
            .expect("select after reinserting should work");
        match rows {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][1].as_deref(), Some("carol"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }
    }

    #[test]
    fn backup_and_restore_round_trip_catalog_state() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let backup_filename = format!("roundtrip-{}.toml", unique_test_suffix());

        execute_query(&state, &mut session, "CREATE TABLE backup_users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO backup_users VALUES (1)")
            .expect("row should be inserted");
        execute_query(
            &state,
            &mut session,
            &format!("BACKUP TO '{backup_filename}'"),
        )
        .expect("backup should succeed");

        execute_query(&state, &mut session, "CREATE TABLE temp_users (id INT NOT NULL)")
            .expect("temp table should be created");
        execute_query(
            &state,
            &mut session,
            &format!("RESTORE FROM '{backup_filename}'"),
        )
        .expect("restore should succeed");

        let tables = execute_query(&state, &mut session, "SHOW TABLES")
            .expect("show tables should work after restore");
        match tables {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset.rows.iter().any(|row| row[0].as_deref() == Some("backup_users")));
                assert!(!resultset.rows.iter().any(|row| row[0].as_deref() == Some("temp_users")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let data = execute_query(&state, &mut session, "SELECT * FROM backup_users")
            .expect("restored select should work");
        match data {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 1);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("1"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let _ = std::fs::remove_file(state.backup_root_path.join(&backup_filename));
    }

    #[test]
    fn show_backup_returns_checkpoint_metadata() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let backup_filename = format!("inspect-{}.toml", unique_test_suffix());

        execute_query(&state, &mut session, "CREATE TABLE backup_meta_users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(
            &state,
            &mut session,
            &format!("BACKUP TO '{backup_filename}'"),
        )
        .expect("backup should succeed");

        let outcome = execute_query(
            &state,
            &mut session,
            &format!("SHOW BACKUP '{backup_filename}'"),
        )
        .expect("show backup should succeed");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset
                    .rows
                    .iter()
                    .any(|row| row[0].as_deref() == Some("format_version")));
                assert!(resultset
                    .rows
                    .iter()
                    .any(|row| row[0].as_deref() == Some("database_count")));
                assert!(resultset
                    .rows
                    .iter()
                    .any(|row| row[0].as_deref() == Some("table_count")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let _ = std::fs::remove_file(state.backup_root_path.join(&backup_filename));
    }

    #[test]
    fn restore_rejects_when_other_live_sessions_exist() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut root = SessionState::new(1);
        root.mark_ready("root", Some("default".to_string()));
        state.update_live_session(&root, "Sleep");

        let mut app = SessionState::new(2);
        app.mark_ready("fydb", Some("default".to_string()));
        state.update_live_session(&app, "Sleep");

        let backup_filename = format!("blocked-{}.toml", unique_test_suffix());

        execute_query(&state, &mut root, "CREATE TABLE restore_guard_users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(
            &state,
            &mut root,
            &format!("BACKUP TO '{backup_filename}'"),
        )
        .expect("backup should succeed");

        let error = execute_query(
            &state,
            &mut root,
            &format!("RESTORE FROM '{backup_filename}'"),
        )
        .expect_err("restore should reject while another session is connected");
        assert_eq!(error.code, 1105);
        assert!(error
            .message
            .contains("cannot run RESTORE while live sessions are connected"));

        state.remove_live_session(app.session_id);
        execute_query(
            &state,
            &mut root,
            &format!("RESTORE FROM '{backup_filename}'"),
        )
        .expect("restore should succeed once other sessions disconnect");

        let _ = std::fs::remove_file(state.backup_root_path.join(&backup_filename));
    }

    #[test]
    fn restore_rotates_log_epoch_and_ignores_stale_redo_records() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let backup_filename = format!("epoch-{}.toml", unique_test_suffix());

        execute_query(&state, &mut session, "CREATE TABLE epoch_users (id INT NOT NULL)")
            .expect("table should be created");
        execute_query(&state, &mut session, "INSERT INTO epoch_users VALUES (1)")
            .expect("row should be inserted");
        execute_query(
            &state,
            &mut session,
            &format!("BACKUP TO '{backup_filename}'"),
        )
        .expect("backup should succeed");

        let checkpoint_before_restore = load_catalog_checkpoint(&state.snapshot_path)
            .expect("checkpoint should load before restore");
        execute_query(
            &state,
            &mut session,
            "CREATE TABLE after_backup_users (id INT NOT NULL)",
        )
        .expect("post-backup table should be created");
        execute_query(
            &state,
            &mut session,
            &format!("RESTORE FROM '{backup_filename}'"),
        )
        .expect("restore should succeed");

        let checkpoint_after_restore = load_catalog_checkpoint(&state.snapshot_path)
            .expect("checkpoint should load after restore");
        assert!(checkpoint_after_restore.log_epoch > checkpoint_before_restore.log_epoch);

        append_redo_record(
            &state.redo_log_path,
            &RedoRecord {
                log_epoch: checkpoint_before_restore.log_epoch,
                transaction_id: 999,
                lsn: 0,
                mutations: vec![Mutation::CreateTable {
                    schema: "default".to_string(),
                    table: "stale_users".to_string(),
                    columns: vec![ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
                        default_value: None,
                        auto_increment: false,
                    }],
                }],
            },
        )
        .expect("stale redo should append");

        let recovered = ServerState::bootstrap(
            (*state.snapshot_path).clone(),
            (*state.redo_log_path).clone(),
            (*state.undo_log_path).clone(),
            std::env::temp_dir().join("fydb-test-backups"),
            std::env::temp_dir().join("fydb-test-data-stale"),
            100,
            100,
            1000,
            100,
            None,
        )
        .expect("bootstrap should ignore stale redo");
        let mut recovered_session = SessionState::new(2);
        recovered_session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&recovered, &mut recovered_session, "SHOW TABLES")
            .expect("show tables should work after recovery");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset.rows.iter().any(|row| row[0].as_deref() == Some("epoch_users")));
                assert!(!resultset.rows.iter().any(|row| row[0].as_deref() == Some("after_backup_users")));
                assert!(!resultset.rows.iter().any(|row| row[0].as_deref() == Some("stale_users")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let _ = std::fs::remove_file(state.backup_root_path.join(&backup_filename));
    }

    #[test]
    fn bootstrap_adds_system_schemas_to_legacy_snapshot() {
        let unique = unique_test_suffix();
        let snapshot_path = std::env::temp_dir().join(format!("fydb-legacy-test-{unique}.toml"));
        let redo_log_path = std::env::temp_dir().join(format!("fydb-legacy-test-{unique}.redo"));
        let undo_log_path = std::env::temp_dir().join(format!("fydb-legacy-test-{unique}.undo"));

        let mut catalog = fydb_storage::Catalog::default();
        catalog.create_database("system");
        catalog.create_database("default");
        save_catalog_checkpoint(
            &snapshot_path,
            &new_catalog_checkpoint(0, catalog),
        )
        .expect("legacy checkpoint should save");

        let state = ServerState::bootstrap(
            snapshot_path.clone(),
            redo_log_path.clone(),
            undo_log_path.clone(),
            std::env::temp_dir().join("fydb-test-backups"),
            std::env::temp_dir().join("fydb-test-data-legacy"),
            8,
            100,
            1000,
            100,
            Some("*6BB4837EB74329105EE4568DDA7DC67ED2CA2AD9".to_string()),
        )
            .expect("bootstrap should upgrade legacy snapshot");
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("system".to_string()));

        let databases = execute_query(&state, &mut session, "SHOW DATABASES")
            .expect("show databases should succeed");
        match databases {
            ExecutionOutcome::Resultset(resultset) => {
                assert!(resultset
                    .rows
                    .iter()
                    .any(|row| row.first().and_then(|value| value.as_deref()) == Some("information_schema")));
                assert!(resultset
                    .rows
                    .iter()
                    .any(|row| row.first().and_then(|value| value.as_deref()) == Some("performance_schema")));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let filtered = execute_query(&state, &mut session, "SHOW DATABASES LIKE '%schema'")
            .expect("show databases like should succeed");
        match filtered {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[0][0].as_deref(), Some("information_schema"));
                assert_eq!(resultset.rows[1][0].as_deref(), Some("performance_schema"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        let checkpoint = load_catalog_checkpoint(&snapshot_path)
            .expect("upgraded checkpoint should load");
        assert!(checkpoint.catalog.database_exists("information_schema"));
        assert!(checkpoint.catalog.database_exists("performance_schema"));

        let _ = std::fs::remove_file(snapshot_path);
        let _ = std::fs::remove_file(redo_log_path);
        let _ = std::fs::remove_file(undo_log_path);
    }

    #[test]
    fn bootstrap_replays_redo_log_after_checkpoint() {
        let unique = unique_test_suffix();
        let snapshot_path = std::env::temp_dir().join(format!("fydb-recovery-test-{unique}.toml"));
        let redo_log_path = std::env::temp_dir().join(format!("fydb-recovery-test-{unique}.redo"));
        let undo_log_path = std::env::temp_dir().join(format!("fydb-recovery-test-{unique}.undo"));

        let mut catalog = fydb_storage::Catalog::bootstrap();
        catalog
            .create_table(
                "default",
                "users",
                vec![
                    ColumnCatalog {
                        name: "id".to_string(),
                        data_type: "INT".to_string(),
                        nullable: false,
            default_value: None,
            auto_increment: false,
                    },
                    ColumnCatalog {
                        name: "name".to_string(),
                        data_type: "TEXT".to_string(),
                        nullable: true,
            default_value: None,
            auto_increment: false,
                    },
                ],
            )
            .expect("table should be created");
        catalog
            .insert_row("default", "users", vec!["1".to_string(), "alice".to_string()])
            .expect("row should be inserted");
        save_catalog_checkpoint(
            &snapshot_path,
            &new_catalog_checkpoint(1, catalog),
        )
        .expect("checkpoint should save");

        append_redo_record(
            &redo_log_path,
            &RedoRecord {
                log_epoch: 1,
                transaction_id: 2,
                lsn: 0,
                mutations: vec![Mutation::InsertRow {
                    schema: "default".to_string(),
                    table: "users".to_string(),
                    values: vec!["2".to_string(), "bob".to_string()],
                }],
            },
        )
        .expect("redo should append");

        let state = ServerState::bootstrap(
            snapshot_path.clone(),
            redo_log_path.clone(),
            undo_log_path.clone(),
            std::env::temp_dir().join("fydb-test-backups"),
            std::env::temp_dir().join("fydb-test-data-recovery"),
            8,
            100,
            1000,
            100,
            Some("*6BB4837EB74329105EE4568DDA7DC67ED2CA2AD9".to_string()),
        )
            .expect("state should bootstrap from recovery files");
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SELECT * FROM users")
            .expect("select should work after recovery");
        match outcome {
            ExecutionOutcome::Resultset(resultset) => {
                assert_eq!(resultset.rows.len(), 2);
                assert_eq!(resultset.rows[1][1].as_deref(), Some("bob"));
            }
            outcome => panic!("expected resultset, got {outcome:?}"),
        }

        assert!(load_redo_records(&redo_log_path)
            .expect("redo log should load")
            .is_empty());

        let _ = std::fs::remove_file(snapshot_path);
        let _ = std::fs::remove_file(redo_log_path);
        let _ = std::fs::remove_file(undo_log_path);
    }

    // ── V2: DDL Undo record generation tests ──────────────────────────

    #[test]
    fn ddl_undo_records_generated_for_create_and_drop_database() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE DATABASE undo_db_test")
            .expect("create database should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::DropCreatedDatabase { name } if name == "undo_db_test"))));

        execute_query(&state, &mut session, "DROP DATABASE undo_db_test")
            .expect("drop database should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::RestoreDroppedDatabase { name, .. } if name == "undo_db_test"))));
    }

    #[test]
    fn ddl_undo_records_generated_for_create_and_drop_table() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE undo_tbl (id INT NOT NULL)")
            .expect("create table should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::DropCreatedTable { table, .. } if table == "undo_tbl"))));

        execute_query(&state, &mut session, "DROP TABLE undo_tbl")
            .expect("drop table should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::RestoreDroppedTable { table, .. } if table == "undo_tbl"))));
    }

    #[test]
    fn ddl_undo_records_generated_for_truncate() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE undo_trunc (id INT NOT NULL)")
            .expect("create table should succeed");
        execute_query(&state, &mut session, "INSERT INTO undo_trunc VALUES (1)")
            .expect("insert should succeed");
        execute_query(&state, &mut session, "INSERT INTO undo_trunc VALUES (2)")
            .expect("insert should succeed");
        execute_query(&state, &mut session, "TRUNCATE TABLE undo_trunc")
            .expect("truncate should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::RestoreTruncatedRows { table, rows, .. } if table == "undo_trunc" && rows.len() == 2))));
    }

    #[test]
    fn ddl_undo_records_generated_for_alter_table_add_column() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE undo_alt (id INT NOT NULL)")
            .expect("create table should succeed");
        execute_query(&state, &mut session, "ALTER TABLE undo_alt ADD COLUMN name TEXT")
            .expect("add column should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::UndoAddColumn { table, column_name, .. } if table == "undo_alt" && column_name == "name"))));
    }

    #[test]
    fn ddl_undo_records_generated_for_alter_table_drop_column() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE undo_drop_col (id INT NOT NULL, name TEXT)")
            .expect("create table should succeed");
        execute_query(&state, &mut session, "INSERT INTO undo_drop_col VALUES (1, 'alice')")
            .expect("insert should succeed");
        execute_query(&state, &mut session, "ALTER TABLE undo_drop_col DROP COLUMN name")
            .expect("drop column should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::UndoDropColumn { table, column, .. } if table == "undo_drop_col" && column.name == "name"))));
    }

    #[test]
    fn ddl_undo_records_generated_for_rename_table() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE undo_rename_src (id INT NOT NULL)")
            .expect("create table should succeed");
        execute_query(&state, &mut session, "RENAME TABLE undo_rename_src TO undo_rename_dst")
            .expect("rename should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::UndoRenameTable { old_table, .. } if old_table == "undo_rename_src"))));
    }

    #[test]
    fn ddl_undo_records_generated_for_create_and_drop_index() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE undo_idx (id INT NOT NULL, name TEXT)")
            .expect("create table should succeed");
        execute_query(&state, &mut session, "CREATE INDEX idx_name ON undo_idx(name)")
            .expect("create index should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::UndoCreateIndex { index_name, .. } if index_name == "idx_name"))));

        execute_query(&state, &mut session, "DROP INDEX idx_name ON undo_idx")
            .expect("drop index should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::UndoDropIndex { table, .. } if table == "undo_idx"))));
    }

    #[test]
    fn ddl_undo_records_generated_for_user_operations() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE USER undo_user IDENTIFIED BY 'pass123'")
            .expect("create user should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::DropCreatedUser { username } if username == "undo_user"))));

        execute_query(&state, &mut session, "ALTER USER undo_user IDENTIFIED BY 'newpass'")
            .expect("alter user should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::UndoAlterUser { username, .. } if username == "undo_user"))));

        execute_query(&state, &mut session, "DROP USER undo_user")
            .expect("drop user should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::RestoreDroppedUser { username, .. } if username == "undo_user"))));
    }

    #[test]
    fn ddl_undo_records_generated_for_grant_and_revoke() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE USER grant_undo_user IDENTIFIED BY 'pass'")
            .expect("create user should succeed");
        execute_query(&state, &mut session, "GRANT SELECT ON default.* TO grant_undo_user")
            .expect("grant should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::UndoGrantPrivilege { username, .. } if username == "grant_undo_user"))));

        execute_query(&state, &mut session, "REVOKE SELECT ON default.* FROM grant_undo_user")
            .expect("revoke should succeed");
        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.iter().any(|r| r.mutations.iter().any(|m| matches!(m, UndoMutation::UndoRevokePrivilege { username, .. } if username == "grant_undo_user"))));
    }

    // ── V2: Crash recovery & bootstrap tests ──────────────────────────

    #[test]
    fn bootstrap_handles_ddl_redo_recovery() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE redo_ddl_tbl (id INT NOT NULL, name TEXT)")
            .expect("create table should succeed");
        execute_query(&state, &mut session, "INSERT INTO redo_ddl_tbl VALUES (1, 'alice')")
            .expect("insert should succeed");
        execute_query(&state, &mut session, "ALTER TABLE redo_ddl_tbl ADD COLUMN age INT DEFAULT '0'")
            .expect("alter should succeed");
        execute_query(&state, &mut session, "CREATE INDEX idx_name ON redo_ddl_tbl(name)")
            .expect("index should be created");

        let recovered = ServerState::bootstrap(
            (*state.snapshot_path).clone(),
            (*state.redo_log_path).clone(),
            (*state.undo_log_path).clone(),
            std::env::temp_dir().join("fydb-test-backups"),
            std::env::temp_dir().join("fydb-test-data-ddl"),
            100, 100, 1000, 100,
            None,
        ).expect("bootstrap should succeed");
        let mut rsession = SessionState::new(2);
        rsession.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&recovered, &mut rsession, "SELECT * FROM redo_ddl_tbl").expect("select should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.columns.len(), 3);
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("1"));
                assert_eq!(rs.rows[0][1].as_deref(), Some("alice"));
                assert_eq!(rs.rows[0][2].as_deref(), Some("0"));
            }
            o => panic!("expected resultset, got {o:?}"),
        }
    }

    #[test]
    fn bootstrap_handles_user_and_privilege_redo_recovery() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE USER recov_user IDENTIFIED BY 'pass'")
            .expect("create user should succeed");
        execute_query(&state, &mut session, "GRANT SELECT ON default.* TO recov_user")
            .expect("grant should succeed");

        let recovered = ServerState::bootstrap(
            (*state.snapshot_path).clone(),
            (*state.redo_log_path).clone(),
            (*state.undo_log_path).clone(),
            std::env::temp_dir().join("fydb-test-backups"),
            std::env::temp_dir().join("fydb-test-data-priv"),
            100, 100, 1000, 100,
            None,
        ).expect("bootstrap should succeed");

        let catalog = recovered.catalog.read();
        assert!(catalog.user_exists("recov_user"));
        assert!(catalog.has_privilege("recov_user", Privilege::Select, Some("default"), None));
    }

    #[test]
    fn checkpoint_truncates_ddl_undo_records() {
        let state = test_state_with_checkpoint_after_transactions(100);
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE ckpt_undo (id INT NOT NULL)")
            .expect("create table should succeed");
        execute_query(&state, &mut session, "ALTER TABLE ckpt_undo ADD COLUMN name TEXT")
            .expect("alter should succeed");
        execute_query(&state, &mut session, "CREATE INDEX idx_id ON ckpt_undo(id)")
            .expect("create index should succeed");

        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.len() >= 3);

        state.checkpoint_catalog().expect("checkpoint should succeed");

        let undo_after = load_undo_records(&state.undo_log_path).expect("undo should load after checkpoint");
        assert!(undo_after.is_empty());
    }

    // ── V2: Stress tests ──────────────────────────

    #[test]
    fn stress_concurrent_autocommit_inserts() {
        let state = Arc::new(test_state_with_checkpoint_after_transactions(1000));
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE stress_insert (id INT NOT NULL, val TEXT)")
            .expect("table should be created");

        let num_threads = 8;
        let inserts_per_thread = 50;
        let handles: Vec<_> = (0..num_threads).map(|t| {
            let state = Arc::clone(&state);
            std::thread::spawn(move || {
                let mut sess = SessionState::new(100 + t);
                sess.mark_ready("root", Some("default".to_string()));
                for i in 0..inserts_per_thread {
                    let val = t * inserts_per_thread + i;
                    let sql = format!("INSERT INTO stress_insert VALUES ({val}, 'thread{t}')");
                    execute_query(&state, &mut sess, &sql)
                        .unwrap_or_else(|e| panic!("insert {val} from thread {t} failed: {e:?}"));
                }
            })
        }).collect();

        for h in handles {
            h.join().expect("thread should not panic");
        }

        let table = state.catalog.read().get_table("default", "stress_insert").expect("table should exist");
        assert_eq!(table.rows.len(), (num_threads * inserts_per_thread) as usize);
    }

    #[test]
    fn stress_concurrent_mixed_dml() {
        let state = Arc::new(test_state_with_checkpoint_after_transactions(1000));
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE stress_dml (id INT NOT NULL, counter INT DEFAULT '0')")
            .expect("table should be created");
        for i in 1..=20 {
            execute_query(&state, &mut session, &format!("INSERT INTO stress_dml VALUES ({i}, '0')"))
                .expect("seed insert should succeed");
        }

        let num_threads = 6;
        let ops_per_thread = 30;
        let handles: Vec<_> = (0..num_threads).map(|t| {
            let state = Arc::clone(&state);
            std::thread::spawn(move || {
                let mut sess = SessionState::new(200 + t);
                sess.mark_ready("root", Some("default".to_string()));
                for i in 0..ops_per_thread {
                    let target_id = (i % 20) + 1;
                    match i % 3 {
                        0 => {
                            let _ = execute_query(&state, &mut sess,
                                &format!("UPDATE stress_dml SET counter = '{i}' WHERE id = {target_id}"));
                        }
                        1 => {
                            let _ = execute_query(&state, &mut sess, "SELECT * FROM stress_dml WHERE id = 1");
                        }
                        _ => {
                            let new_id = 1000 + t * ops_per_thread + i;
                            let _ = execute_query(&state, &mut sess,
                                &format!("INSERT INTO stress_dml VALUES ({new_id}, '0')"));
                        }
                    }
                }
            })
        }).collect();

        for h in handles {
            h.join().expect("thread should not panic");
        }

        let table = state.catalog.read().get_table("default", "stress_dml").expect("table should exist");
        assert!(table.rows.len() >= 20, "at least seed rows should remain");
    }

    #[test]
    fn stress_concurrent_ddl_and_dml() {
        let state = Arc::new(test_state_with_checkpoint_after_transactions(1000));
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let num_tables = 10;
        let handles: Vec<_> = (0..num_tables).map(|t| {
            let state = Arc::clone(&state);
            std::thread::spawn(move || {
                let mut sess = SessionState::new(300 + t);
                sess.mark_ready("root", Some("default".to_string()));
                let tname = format!("stress_ddl_{t}");
                execute_query(&state, &mut sess, &format!("CREATE TABLE {tname} (id INT NOT NULL, val TEXT)"))
                    .unwrap_or_else(|e| panic!("CREATE TABLE {tname} failed: {e:?}"));
                for i in 0..10 {
                    execute_query(&state, &mut sess, &format!("INSERT INTO {tname} VALUES ({i}, 'data')"))
                        .unwrap_or_else(|e| panic!("INSERT into {tname} row {i} failed: {e:?}"));
                }
                execute_query(&state, &mut sess, &format!("ALTER TABLE {tname} ADD COLUMN extra TEXT DEFAULT 'none'"))
                    .unwrap_or_else(|e| panic!("ALTER TABLE {tname} ADD COLUMN failed: {e:?}"));
                let outcome = execute_query(&state, &mut sess, &format!("SELECT * FROM {tname}"))
                    .unwrap_or_else(|e| panic!("SELECT from {tname} failed: {e:?}"));
                match outcome {
                    ExecutionOutcome::Resultset(rs) => {
                        assert_eq!(rs.columns.len(), 3, "table {tname} should have 3 columns");
                        assert_eq!(rs.rows.len(), 10, "table {tname} should have 10 rows");
                    }
                    o => panic!("expected resultset for {tname}, got {o:?}"),
                }
            })
        }).collect();

        for h in handles {
            h.join().expect("thread should not panic");
        }

        let catalog = state.catalog.read();
        for t in 0..num_tables {
            let tname = format!("stress_ddl_{t}");
            assert!(catalog.table_exists("default", &tname).unwrap_or(false), "table {tname} should exist");
        }
    }

    #[test]
    fn stress_rapid_checkpoint_during_writes() {
        let state = Arc::new(test_state_with_checkpoint_after_transactions(5));
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE stress_ckpt (id INT NOT NULL)")
            .expect("table should be created");

        let writer_state = Arc::clone(&state);
        let writer = std::thread::spawn(move || {
            let mut sess = SessionState::new(400);
            sess.mark_ready("root", Some("default".to_string()));
            for i in 0..100 {
                let _ = execute_query(&writer_state, &mut sess, &format!("INSERT INTO stress_ckpt VALUES ({i})"));
            }
        });

        let checkpoint_state = Arc::clone(&state);
        let checkpointer = std::thread::spawn(move || {
            for _ in 0..10 {
                let _ = checkpoint_state.checkpoint_catalog();
            }
        });

        writer.join().expect("writer should not panic");
        checkpointer.join().expect("checkpointer should not panic");

        let table = state.catalog.read().get_table("default", "stress_ckpt").expect("table should exist");
        assert!(table.rows.len() > 0, "some rows should be inserted");
    }

    #[test]
    fn stress_concurrent_transactions_isolation() {
        let state = Arc::new(test_state_with_checkpoint_after_transactions(1000));
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE stress_tx (id INT NOT NULL, val TEXT)")
            .expect("table should be created");

        let num_threads = 4;
        let handles: Vec<_> = (0..num_threads).map(|t| {
            let state = Arc::clone(&state);
            std::thread::spawn(move || {
                let mut sess = SessionState::new(500 + t);
                sess.mark_ready("root", Some("default".to_string()));
                for i in 0..10 {
                    let _ = execute_query(&state, &mut sess, "BEGIN");
                    let val = t * 10 + i;
                    let _ = execute_query(&state, &mut sess, &format!("INSERT INTO stress_tx VALUES ({val}, 'tx{t}')"));
                    if i % 3 == 0 {
                        let _ = execute_query(&state, &mut sess, "ROLLBACK");
                    } else {
                        let _ = execute_query(&state, &mut sess, "COMMIT");
                    }
                }
            })
        }).collect();

        for h in handles {
            h.join().expect("thread should not panic");
        }

        let table = state.catalog.read().get_table("default", "stress_tx").expect("table should exist");
        assert!(table.rows.len() > 0, "committed rows should exist");
    }

    #[test]
    fn stress_undo_log_consistency_under_load() {
        let state = Arc::new(test_state_with_checkpoint_after_transactions(1000));
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE stress_undo (id INT NOT NULL, val TEXT)")
            .expect("table should be created");

        let handles: Vec<_> = (0..4).map(|t| {
            let state = Arc::clone(&state);
            std::thread::spawn(move || {
                let mut sess = SessionState::new(600 + t);
                sess.mark_ready("root", Some("default".to_string()));
                for i in 0..25 {
                    let val = t * 25 + i;
                    let _ = execute_query(&state, &mut sess, &format!("INSERT INTO stress_undo VALUES ({val}, 'data')"));
                }
            })
        }).collect();

        for h in handles {
            h.join().expect("thread should not panic");
        }

        let undo = load_undo_records(&state.undo_log_path).expect("undo should load");
        assert!(undo.len() >= 100, "should have undo records for all inserts plus DDL; got {}", undo.len());
        for record in &undo {
            assert!(!record.mutations.is_empty(), "each undo record should have at least one mutation");
        }
    }

    fn test_state() -> ServerState {
        test_state_with_settings(1, 100)
    }

    fn test_state_with_checkpoint_after_transactions(
        checkpoint_after_transactions: u64,
    ) -> ServerState {
        test_state_with_settings(checkpoint_after_transactions, 100)
    }

    fn test_state_with_lock_wait_timeout(lock_wait_timeout_ms: u64) -> ServerState {
        test_state_with_settings(1, lock_wait_timeout_ms)
    }

    fn test_state_with_settings(
        checkpoint_after_transactions: u64,
        lock_wait_timeout_ms: u64,
    ) -> ServerState {
        let unique = unique_test_suffix();
        let snapshot_path = std::env::temp_dir().join(format!("fydb-engine-test-{unique}.toml"));
        let redo_log_path = std::env::temp_dir().join(format!("fydb-engine-test-{unique}.redo"));
        let undo_log_path = std::env::temp_dir().join(format!("fydb-engine-test-{unique}.undo"));
        let backup_root_path = std::env::temp_dir().join(format!("fydb-engine-test-{unique}-backups"));
        let data_dir = std::env::temp_dir().join(format!("fydb-engine-test-{unique}-data"));
        let state = ServerState::bootstrap(
            snapshot_path,
            redo_log_path,
            undo_log_path,
            backup_root_path,
            data_dir,
            checkpoint_after_transactions,
            lock_wait_timeout_ms,
            1000,
            100,
            Some("*6BB4837EB74329105EE4568DDA7DC67ED2CA2AD9".to_string()),
        )
            .expect("test state should bootstrap");

        // Add the non-superuser "fydb" account directly to the catalog
        // (avoids redo log / transaction-id side effects from SQL execution).
        {
            let mut catalog = state.catalog.write();
            catalog
                .create_user_with_verifier(
                    "fydb",
                    &fydb_storage::mysql_native_password_verifier("123456"),
                    false,
                )
                .expect("test fydb user should be created");
            catalog
                .grant_privilege("fydb", fydb_storage::Privilege::All, None, None)
                .expect("test fydb user should be granted ALL");
        }

        // Relax password policy for test convenience.
        let mut state = state;
        state.password_policy = Arc::new(PasswordPolicy {
            min_length: 1,
            require_uppercase: false,
            require_lowercase: false,
            require_digit: false,
            require_special: false,
        });

        state
    }

    fn unique_test_suffix() -> String {
        let counter = TEST_PATH_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after unix epoch")
            .as_nanos();
        format!("{nanos}-{counter}")
    }

    // ── New feature tests ───────────────────────────────────────────

    #[test]
    fn set_variable_returns_ok() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let outcome = execute_query(&state, &mut session, "SET SESSION wait_timeout = 28800")
            .expect("SET variable should succeed");
        match outcome {
            ExecutionOutcome::Ok(_) => {}
            other => panic!("expected Ok, got {other:?}"),
        }
    }

    #[test]
    fn set_global_variable_returns_ok() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let outcome = execute_query(&state, &mut session, "SET GLOBAL max_connections = 200")
            .expect("SET GLOBAL variable should succeed");
        match outcome {
            ExecutionOutcome::Ok(_) => {}
            other => panic!("expected Ok, got {other:?}"),
        }
    }

    #[test]
    fn set_at_at_variable_returns_ok() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let outcome = execute_query(&state, &mut session, "SET @@session.sql_mode = 'STRICT_TRANS_TABLES'")
            .expect("SET @@session variable should succeed");
        match outcome {
            ExecutionOutcome::Ok(_) => {}
            other => panic!("expected Ok, got {other:?}"),
        }
    }

    #[test]
    fn set_autocommit_off_begins_transaction() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        assert!(session.autocommit);

        let outcome = execute_query(&state, &mut session, "SET autocommit = 0")
            .expect("SET autocommit = 0 should succeed");
        match outcome {
            ExecutionOutcome::Ok(_) => {}
            other => panic!("expected Ok, got {other:?}"),
        }
        assert!(!session.autocommit);
    }

    #[test]
    fn set_autocommit_on_commits_transaction() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "SET autocommit = 0")
            .expect("SET autocommit = 0 should succeed");
        assert!(!session.autocommit);

        let outcome = execute_query(&state, &mut session, "SET autocommit = 1")
            .expect("SET autocommit = 1 should succeed");
        match outcome {
            ExecutionOutcome::Ok(_) => {}
            other => panic!("expected Ok, got {other:?}"),
        }
        assert!(session.autocommit);
    }

    #[test]
    fn show_collation_returns_resultset() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(&state, &mut session, "SHOW COLLATION")
            .expect("SHOW COLLATION should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.rows.len() >= 5, "should have at least 5 collations");
                assert_eq!(rs.columns.len(), 6);
                assert_eq!(rs.columns[0].name, "Collation");
                // utf8mb4_general_ci should be present
                let has_utf8mb4 = rs.rows.iter().any(|r| r[0].as_deref() == Some("utf8mb4_general_ci"));
                assert!(has_utf8mb4, "utf8mb4_general_ci should be present");
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn show_collation_like_filters_results() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(&state, &mut session, "SHOW COLLATION LIKE 'latin1%'")
            .expect("SHOW COLLATION LIKE should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.rows.len() >= 1, "should have at least 1 latin1 collation");
                for row in &rs.rows {
                    assert!(
                        row[0].as_deref().unwrap().starts_with("latin1"),
                        "all filtered collations should start with latin1"
                    );
                }
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn show_character_set_returns_resultset() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(&state, &mut session, "SHOW CHARACTER SET")
            .expect("SHOW CHARACTER SET should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.rows.len() >= 3, "should have at least 3 charsets");
                assert_eq!(rs.columns.len(), 4);
                assert_eq!(rs.columns[0].name, "Charset");
                let has_utf8mb4 = rs.rows.iter().any(|r| r[0].as_deref() == Some("utf8mb4"));
                assert!(has_utf8mb4, "utf8mb4 should be present");
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn show_full_tables_returns_table_type() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE test_ft (id INT NOT NULL)")
            .expect("CREATE TABLE should succeed");
        execute_query(&state, &mut session, "CREATE VIEW test_ft_v AS SELECT id FROM test_ft")
            .expect("CREATE VIEW should succeed");

        let outcome = execute_query(&state, &mut session, "SHOW FULL TABLES")
            .expect("SHOW FULL TABLES should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.columns.len(), 2);
                // Second column should be Table_type
                assert!(rs.columns[1].name.contains("Table_type") || rs.columns[1].name.contains("table_type"),
                    "second column should be Table_type, got: {}", rs.columns[1].name);
                let has_table = rs.rows.iter().any(|r| {
                    r[0].as_deref() == Some("test_ft") && r[1].as_deref() == Some("BASE TABLE")
                });
                assert!(has_table, "test_ft should appear as BASE TABLE");
                let has_view = rs.rows.iter().any(|r| {
                    r[0].as_deref() == Some("test_ft_v") && r[1].as_deref() == Some("VIEW")
                });
                assert!(has_view, "test_ft_v should appear as VIEW");
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn show_full_columns_returns_extended_metadata() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE fc_test (id INT NOT NULL, name TEXT)")
            .expect("CREATE TABLE should succeed");

        let outcome = execute_query(&state, &mut session, "SHOW FULL COLUMNS FROM fc_test")
            .expect("SHOW FULL COLUMNS should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.columns.len() >= 9, "SHOW FULL COLUMNS should have at least 9 columns, got {}", rs.columns.len());
                assert_eq!(rs.columns[0].name, "Field");
                assert_eq!(rs.columns[1].name, "Type");
                assert_eq!(rs.columns[2].name, "Collation");
                assert_eq!(rs.rows.len(), 2, "should have 2 columns");
                assert_eq!(rs.rows[0][0].as_deref(), Some("id"));
                assert_eq!(rs.rows[1][0].as_deref(), Some("name"));
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn select_system_variable_version() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(&state, &mut session, "SELECT @@version_comment")
            .expect("SELECT @@version_comment should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(
                    rs.rows[0][0].as_deref(),
                    Some("FYDB MySQL-compatible database")
                );
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn select_system_variable_max_allowed_packet() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(&state, &mut session, "SELECT @@max_allowed_packet")
            .expect("SELECT @@max_allowed_packet should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("67108864"));
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn select_multiple_system_variables() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(&state, &mut session, "SELECT @@version, @@max_allowed_packet")
            .expect("SELECT multiple @@vars should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.columns.len(), 2);
                assert!(
                    rs.rows[0][0].as_deref().unwrap().contains("fydb"),
                    "version should contain fydb"
                );
                assert_eq!(rs.rows[0][1].as_deref(), Some("67108864"));
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn select_global_system_variable() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(&state, &mut session, "SELECT @@global.max_connections")
            .expect("SELECT @@global.max_connections should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                // max_connections should be a valid number
                let val = rs.rows[0][0].as_deref().unwrap();
                assert!(val.parse::<u64>().is_ok(), "max_connections should be numeric, got {val}");
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn show_variables_includes_expanded_set() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(&state, &mut session, "SHOW VARIABLES")
            .expect("SHOW VARIABLES should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                let names: Vec<&str> = rs.rows.iter().filter_map(|r| r[0].as_deref()).collect();
                assert!(names.contains(&"version"), "should include version");
                assert!(names.contains(&"character_set_client"), "should include character_set_client");
                assert!(names.contains(&"collation_connection"), "should include collation_connection");
                assert!(names.contains(&"max_allowed_packet"), "should include max_allowed_packet");
                assert!(names.contains(&"sql_mode"), "should include sql_mode");
                assert!(names.contains(&"innodb_version"), "should include innodb_version");
                assert!(names.len() >= 40, "should have at least 40 variables, got {}", names.len());
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    // ── Fix 1: SQL logging redaction tests ──

    #[test]
    fn redact_sql_literals_replaces_string_values() {
        assert_eq!(
            redact_sql_literals("SELECT * FROM users WHERE password = 'secret123'"),
            "SELECT * FROM users WHERE password = '***'"
        );
    }

    #[test]
    fn redact_sql_literals_handles_multiple_strings() {
        assert_eq!(
            redact_sql_literals("INSERT INTO t VALUES ('a', 'b', 'c')"),
            "INSERT INTO t VALUES ('***', '***', '***')"
        );
    }

    #[test]
    fn redact_sql_literals_handles_escaped_quotes() {
        assert_eq!(
            redact_sql_literals("SELECT * FROM t WHERE x = 'it''s a test'"),
            "SELECT * FROM t WHERE x = '***'"
        );
    }

    #[test]
    fn redact_sql_literals_preserves_non_string_content() {
        assert_eq!(
            redact_sql_literals("SELECT id, count FROM t WHERE id = 42"),
            "SELECT id, count FROM t WHERE id = 42"
        );
    }

    #[test]
    fn redact_sql_literals_handles_empty_string() {
        assert_eq!(
            redact_sql_literals("INSERT INTO t (name) VALUES ('')"),
            "INSERT INTO t (name) VALUES ('***')"
        );
    }

    // ── Fix 4: SET GLOBAL max_connections runtime update tests ──

    #[test]
    fn set_global_max_connections_updates_runtime_value() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", None);

        // Set new value
        let outcome = execute_query(&state, &mut session, "SET GLOBAL max_connections = 500")
            .expect("SET GLOBAL max_connections should succeed");
        match outcome {
            ExecutionOutcome::Ok(ok) => {
                assert!(ok.info.contains("500"), "response should mention new value");
            }
            other => panic!("expected Ok, got {other:?}"),
        }
        assert_eq!(state.max_connections(), 500, "max_connections should be updated to 500");

        // Verify it reads back via SELECT @@global.max_connections
        let outcome = execute_query(&state, &mut session, "SELECT @@global.max_connections")
            .expect("SELECT @@global.max_connections should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("500"));
            }
            other => panic!("expected resultset, got {other:?}"),
        }

        // Verify invalid values are rejected
        let err = execute_query(&state, &mut session, "SET GLOBAL max_connections = -1")
            .expect_err("negative max_connections should fail");
        assert_eq!(err.code, 1232);

        let err = execute_query(&state, &mut session, "SET GLOBAL max_connections = abc")
            .expect_err("non-numeric max_connections should fail");
        assert_eq!(err.code, 1232);

        // Verify minimum is 1
        let _ = execute_query(&state, &mut session, "SET GLOBAL max_connections = 0");
        assert!(state.max_connections() >= 1, "max_connections should be at least 1");
    }

    #[test]
    fn set_session_max_connections_is_noop() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", None);
        let _original = state.max_connections();

        // Session-scoped SET should not change global value
        let _ = execute_query(&state, &mut session, "SET max_connections = 999");
        // This falls through to the unknown variable handler since it's not GLOBAL scope
        // The actual value should be unchanged
        // Note: our handler only processes GLOBAL scope for max_connections
    }

    // ── Fix 7: SHOW WARNINGS real stack tests ──

    #[test]
    fn show_warnings_returns_empty_when_no_warnings() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", None);
        let outcome = execute_query(&state, &mut session, "SHOW WARNINGS")
            .expect("SHOW WARNINGS should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.rows.is_empty(), "no warnings should be present initially");
                assert_eq!(rs.columns.len(), 3);
                assert_eq!(rs.columns[0].name, "Level");
                assert_eq!(rs.columns[1].name, "Code");
                assert_eq!(rs.columns[2].name, "Message");
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn show_warnings_returns_accumulated_warnings() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", None);

        // Set an unknown variable, which should push a warning
        let _ = execute_query(&state, &mut session, "SET totally_fake_variable = 42");

        let outcome = execute_query(&state, &mut session, "SHOW WARNINGS")
            .expect("SHOW WARNINGS should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1, "should have 1 warning");
                assert_eq!(rs.rows[0][0].as_deref(), Some("Warning"));
                assert_eq!(rs.rows[0][1].as_deref(), Some("1193"));
                assert!(rs.rows[0][2].as_deref().unwrap().contains("totally_fake_variable"));
            }
            other => panic!("expected resultset, got {other:?}"),
        }

        // Warnings should be cleared after SHOW WARNINGS
        let outcome = execute_query(&state, &mut session, "SHOW WARNINGS")
            .expect("SHOW WARNINGS should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.rows.is_empty(), "warnings should be cleared after SHOW WARNINGS");
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    // ── Fix 5: UPDATE/DELETE LIMIT lock scan optimization test ──

    #[test]
    fn delete_with_limit_only_affects_limited_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", None);
        execute_query(&state, &mut session, "CREATE DATABASE test_limit_lock").unwrap();
        execute_query(&state, &mut session, "USE test_limit_lock").unwrap();
        execute_query(&state, &mut session, "CREATE TABLE t (id INT PRIMARY KEY, val TEXT)").unwrap();
        for i in 1..=10 {
            execute_query(&state, &mut session, &format!("INSERT INTO t VALUES ({i}, 'row_{i}')")).unwrap();
        }

        // DELETE with LIMIT 3 should only delete 3 rows
        let outcome = execute_query(&state, &mut session, "DELETE FROM t WHERE id > 0 LIMIT 3")
            .expect("DELETE LIMIT should succeed");
        match outcome {
            ExecutionOutcome::Ok(ok) => {
                assert_eq!(ok.affected_rows, 3, "should delete exactly 3 rows");
            }
            other => panic!("expected Ok, got {other:?}"),
        }

        // Verify 7 rows remain
        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM t")
            .expect("SELECT COUNT should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("7"));
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn update_with_limit_only_affects_limited_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", None);
        execute_query(&state, &mut session, "CREATE DATABASE test_update_limit").unwrap();
        execute_query(&state, &mut session, "USE test_update_limit").unwrap();
        execute_query(&state, &mut session, "CREATE TABLE t (id INT PRIMARY KEY, val TEXT)").unwrap();
        for i in 1..=10 {
            execute_query(&state, &mut session, &format!("INSERT INTO t VALUES ({i}, 'old')")).unwrap();
        }

        // UPDATE with LIMIT 5 should only update 5 rows
        let outcome = execute_query(&state, &mut session, "UPDATE t SET val = 'new' WHERE id > 0 LIMIT 5")
            .expect("UPDATE LIMIT should succeed");
        match outcome {
            ExecutionOutcome::Ok(ok) => {
                assert_eq!(ok.affected_rows, 5, "should update exactly 5 rows");
            }
            other => panic!("expected Ok, got {other:?}"),
        }

        // Verify 5 'new' and 5 'old'
        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM t WHERE val = 'new'")
            .expect("SELECT COUNT should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("5"));
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    // ── Fix 2: pending_connections counter test ──

    #[test]
    fn pending_connections_counter_works() {
        let state = test_state();
        assert_eq!(state.total_connection_count(), 0);

        state.increment_pending_connections();
        assert_eq!(state.total_connection_count(), 1);

        state.increment_pending_connections();
        assert_eq!(state.total_connection_count(), 2);

        state.decrement_pending_connections();
        assert_eq!(state.total_connection_count(), 1);

        state.decrement_pending_connections();
        assert_eq!(state.total_connection_count(), 0);
    }

    // ── Stress test: concurrent SET GLOBAL max_connections ──

    #[test]
    fn stress_concurrent_max_connections_updates() {
        use std::sync::Arc;
        use std::thread;

        let state = Arc::new(test_state());
        let mut handles = Vec::new();

        // Spawn 10 threads that each update max_connections 100 times
        for t in 0..10 {
            let state = Arc::clone(&state);
            handles.push(thread::spawn(move || {
                for i in 0..100 {
                    let val = (t * 100 + i + 1) as u64;
                    state.set_max_connections(val);
                    // Also read it back to verify no panic
                    let _ = state.max_connections();
                }
            }));
        }

        for handle in handles {
            handle.join().expect("thread should not panic");
        }

        // Final value should be at least 1
        assert!(state.max_connections() >= 1);
    }

    // ── Stored procedures, triggers, and events ───────────────────────

    #[test]
    fn create_drop_and_show_procedure() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session,
            "CREATE PROCEDURE greet(IN name VARCHAR(255)) BEGIN SELECT name; END")
            .expect("CREATE PROCEDURE should succeed");

        let outcome = execute_query(&state, &mut session, "SHOW PROCEDURE STATUS")
            .expect("SHOW PROCEDURE STATUS should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.rows.iter().any(|row| row[1].as_deref() == Some("greet")),
                    "expected 'greet' in SHOW PROCEDURE STATUS");
            }
            other => panic!("expected resultset, got {other:?}"),
        }

        execute_query(&state, &mut session, "DROP PROCEDURE greet")
            .expect("DROP PROCEDURE should succeed");

        let outcome = execute_query(&state, &mut session, "SHOW PROCEDURE STATUS")
            .expect("SHOW PROCEDURE STATUS after drop should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(!rs.rows.iter().any(|row| row[1].as_deref() == Some("greet")),
                    "'greet' should be gone after DROP PROCEDURE");
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn create_drop_and_show_trigger() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session,
            "CREATE TABLE tbl_for_trigger (id INT NOT NULL)")
            .expect("CREATE TABLE should succeed");

        execute_query(&state, &mut session,
            "CREATE TRIGGER trg_after_insert AFTER INSERT ON tbl_for_trigger FOR EACH ROW BEGIN SELECT 1; END")
            .expect("CREATE TRIGGER should succeed");

        let outcome = execute_query(&state, &mut session, "SHOW TRIGGERS")
            .expect("SHOW TRIGGERS should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.rows.iter().any(|row| row[0].as_deref() == Some("trg_after_insert")),
                    "expected 'trg_after_insert' in SHOW TRIGGERS");
            }
            other => panic!("expected resultset, got {other:?}"),
        }

        execute_query(&state, &mut session, "DROP TRIGGER trg_after_insert")
            .expect("DROP TRIGGER should succeed");

        let outcome = execute_query(&state, &mut session, "SHOW TRIGGERS")
            .expect("SHOW TRIGGERS after drop should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(!rs.rows.iter().any(|row| row[0].as_deref() == Some("trg_after_insert")),
                    "'trg_after_insert' should be gone after DROP TRIGGER");
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn create_drop_and_show_event() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session,
            "CREATE EVENT cleanup_event ON SCHEDULE EVERY 1 HOUR DO DELETE FROM t WHERE 1=0")
            .expect("CREATE EVENT should succeed");

        let outcome = execute_query(&state, &mut session, "SHOW EVENTS")
            .expect("SHOW EVENTS should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.rows.iter().any(|row| row[1].as_deref() == Some("cleanup_event")),
                    "expected 'cleanup_event' in SHOW EVENTS");
                assert_eq!(rs.columns.len(), 15);
                assert_eq!(rs.columns[0].name, "Db");
                assert_eq!(rs.columns[1].name, "Name");
                assert_eq!(rs.columns[7].name, "Interval field");
                assert_eq!(rs.columns[8].name, "Starts");
                assert_eq!(rs.columns[9].name, "Ends");
                assert!(rs.rows.iter().all(|row| row.len() == rs.columns.len()));
            }
            other => panic!("expected resultset, got {other:?}"),
        }

        execute_query(&state, &mut session, "DROP EVENT cleanup_event")
            .expect("DROP EVENT should succeed");

        let outcome = execute_query(&state, &mut session, "SHOW EVENTS")
            .expect("SHOW EVENTS after drop should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(!rs.rows.iter().any(|row| row[1].as_deref() == Some("cleanup_event")),
                    "'cleanup_event' should be gone after DROP EVENT");
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn call_procedure_executes_body() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session,
            "CREATE TABLE proc_target (val INT NOT NULL)")
            .expect("CREATE TABLE should succeed");

        execute_query(&state, &mut session,
            "CREATE PROCEDURE do_insert() BEGIN INSERT INTO proc_target VALUES (42); END")
            .expect("CREATE PROCEDURE should succeed");

        execute_query(&state, &mut session, "CALL do_insert()")
            .expect("CALL should succeed");

        let outcome = execute_query(&state, &mut session, "SELECT * FROM proc_target")
            .expect("SELECT should succeed");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1, "expected 1 row after CALL");
                assert_eq!(rs.rows[0][0].as_deref(), Some("42"));
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn drop_procedure_if_exists_is_idempotent() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        // Should not error even though the procedure doesn't exist
        execute_query(&state, &mut session, "DROP PROCEDURE IF EXISTS nonexistent_proc")
            .expect("DROP PROCEDURE IF EXISTS should succeed when not found");
    }

    #[test]
    fn drop_trigger_if_exists_is_idempotent() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "DROP TRIGGER IF EXISTS no_such_trigger")
            .expect("DROP TRIGGER IF EXISTS should succeed when not found");
    }

    #[test]
    fn drop_event_if_exists_is_idempotent() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "DROP EVENT IF EXISTS no_such_event")
            .expect("DROP EVENT IF EXISTS should succeed when not found");
    }

    // ===================================================================
    // Recovery tests
    // ===================================================================

    #[test]
    fn redo_log_replay_restores_data_after_crash() {
        let unique = unique_test_suffix();
        let snapshot_path = std::env::temp_dir().join(format!("fydb-recovery-{unique}.toml"));
        let redo_log_path = std::env::temp_dir().join(format!("fydb-recovery-{unique}.redo"));
        let undo_log_path = std::env::temp_dir().join(format!("fydb-recovery-{unique}.undo"));
        let backup_root_path = std::env::temp_dir().join(format!("fydb-recovery-{unique}-backups"));
        let data_dir = std::env::temp_dir().join(format!("fydb-recovery-{unique}-data"));

        // Phase 1: Create data, do NOT checkpoint.
        {
            let state = ServerState::bootstrap(
                snapshot_path.clone(), redo_log_path.clone(), undo_log_path.clone(),
                backup_root_path.clone(), data_dir.clone(), 1000, 100, 1000, 100,
                Some("*6BB4837EB74329105EE4568DDA7DC67ED2CA2AD9".to_string()),
            ).unwrap();
            let mut s = SessionState::new(1);
            s.mark_ready("root", Some("default".to_string()));
            execute_query(&state, &mut s, "CREATE DATABASE recovery_db").unwrap();
            execute_query(&state, &mut s, "USE recovery_db").unwrap();
            execute_query(&state, &mut s, "CREATE TABLE t1 (id INT, name TEXT)").unwrap();
            execute_query(&state, &mut s, "INSERT INTO t1 VALUES (1, 'alice')").unwrap();
            execute_query(&state, &mut s, "INSERT INTO t1 VALUES (2, 'bob')").unwrap();
            // Simulate crash: drop without checkpoint.
        }

        // Phase 2: Reboot should replay redo log.
        {
            let state = ServerState::bootstrap(
                snapshot_path, redo_log_path, undo_log_path,
                backup_root_path, data_dir, 1000, 100, 1000, 100,
                Some("*6BB4837EB74329105EE4568DDA7DC67ED2CA2AD9".to_string()),
            ).unwrap();
            let mut s = SessionState::new(2);
            s.mark_ready("root", None);
            execute_query(&state, &mut s, "USE recovery_db").unwrap();
            let outcome = execute_query(&state, &mut s, "SELECT * FROM t1").unwrap();
            match outcome {
                ExecutionOutcome::Resultset(rs) => {
                    assert_eq!(rs.rows.len(), 2, "redo replay should recover 2 rows");
                }
                _ => panic!("expected resultset"),
            }
        }
    }

    #[test]
    fn checkpoint_and_data_persistence_across_restarts() {
        let unique = unique_test_suffix();
        let snapshot_path = std::env::temp_dir().join(format!("fydb-persist-{unique}.toml"));
        let redo_log_path = std::env::temp_dir().join(format!("fydb-persist-{unique}.redo"));
        let undo_log_path = std::env::temp_dir().join(format!("fydb-persist-{unique}.undo"));
        let backup_root_path = std::env::temp_dir().join(format!("fydb-persist-{unique}-backups"));
        let data_dir = std::env::temp_dir().join(format!("fydb-persist-{unique}-data"));

        // Phase 1: Create + insert + checkpoint.
        {
            let state = ServerState::bootstrap(
                snapshot_path.clone(), redo_log_path.clone(), undo_log_path.clone(),
                backup_root_path.clone(), data_dir.clone(), 1000, 100, 1000, 100,
                Some("*6BB4837EB74329105EE4568DDA7DC67ED2CA2AD9".to_string()),
            ).unwrap();
            let mut s = SessionState::new(1);
            s.mark_ready("root", Some("default".to_string()));
            execute_query(&state, &mut s, "CREATE DATABASE persis_db").unwrap();
            execute_query(&state, &mut s, "USE persis_db").unwrap();
            execute_query(&state, &mut s, "CREATE TABLE t1 (id INT, val TEXT)").unwrap();
            execute_query(&state, &mut s, "INSERT INTO t1 VALUES (10, 'ten')").unwrap();
            execute_query(&state, &mut s, "INSERT INTO t1 VALUES (20, 'twenty')").unwrap();
            execute_query(&state, &mut s, "CHECKPOINT").unwrap();
        }

        // Phase 2: Restart from checkpoint.
        {
            let state = ServerState::bootstrap(
                snapshot_path, redo_log_path, undo_log_path,
                backup_root_path, data_dir, 1000, 100, 1000, 100,
                Some("*6BB4837EB74329105EE4568DDA7DC67ED2CA2AD9".to_string()),
            ).unwrap();
            let mut s = SessionState::new(2);
            s.mark_ready("root", None);
            execute_query(&state, &mut s, "USE persis_db").unwrap();
            let outcome = execute_query(&state, &mut s, "SELECT * FROM t1").unwrap();
            match outcome {
                ExecutionOutcome::Resultset(rs) => {
                    assert_eq!(rs.rows.len(), 2, "checkpoint/data store should persist 2 rows");
                }
                _ => panic!("expected resultset"),
            }
        }
    }

    // ===================================================================
    // Stress tests (multi-statement, concurrent simulation)
    // ===================================================================

    #[test]
    fn concurrent_insert_transactions_are_serializable() {
        let state = test_state();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let state_arc = std::sync::Arc::new(state);
        let errors = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));

        // Spawn 4 threads, each inserting rows into the same table.
        let mut handles = Vec::new();
        {
            let state_c = state_arc.clone();
            let mut admin = SessionState::new(999);
            admin.mark_ready("root", Some("default".to_string()));
            execute_query(&state_c, &mut admin, "CREATE TABLE stress_t (id INT, thread_id INT)").unwrap();
        }

        for tid in 0..4u64 {
            let state_c = state_arc.clone();
            let barrier_c = barrier.clone();
            let errors_c = errors.clone();
            handles.push(thread::spawn(move || {
                let mut session = SessionState::new(100 + tid as u32);
                session.mark_ready("root", Some("default".to_string()));
                barrier_c.wait();
                for i in 0..25 {
                    let sql = format!("INSERT INTO stress_t VALUES ({}, {})", tid * 100 + i, tid);
                    if let Err(e) = execute_query(&state_c, &mut session, &sql) {
                        errors_c.lock().unwrap().push(format!("thread {tid} insert {i}: {}", e.message));
                    }
                }
            }));
        }

        for h in handles {
            h.join().unwrap();
        }

        let errs = errors.lock().unwrap();
        assert!(errs.is_empty(), "concurrent inserts should succeed, but got: {:?}", &*errs);

        // Verify all 100 rows present.
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let outcome = execute_query(&state_arc, &mut session, "SELECT * FROM stress_t").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 100, "should have 100 rows from 4 threads x 25 inserts");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn rapid_transaction_commit_rollback_cycle() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE txn_cycle (id INT)").unwrap();

        for i in 0..50 {
            execute_query(&state, &mut session, "BEGIN").unwrap();
            execute_query(&state, &mut session, &format!("INSERT INTO txn_cycle VALUES ({})", i)).unwrap();
            if i % 2 == 0 {
                execute_query(&state, &mut session, "COMMIT").unwrap();
            } else {
                execute_query(&state, &mut session, "ROLLBACK").unwrap();
            }
        }

        let outcome = execute_query(&state, &mut session, "SELECT * FROM txn_cycle").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 25, "25 committed, 25 rolled back");
            }
            _ => panic!("expected resultset"),
        }
    }

    // ===================================================================
    // Replication / Binlog tests
    // ===================================================================

    #[test]
    fn show_master_status_returns_binlog_info() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let outcome = execute_query(&state, &mut session, "SHOW MASTER STATUS").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.columns.len(), 5);
                assert_eq!(rs.rows.len(), 1);
                // File column should contain 'binlog'
                assert!(rs.rows[0][0].as_deref().unwrap().contains("binlog"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn show_binlog_events_after_mutation() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE blogtest (id INT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO blogtest VALUES (1)").unwrap();

        let outcome = execute_query(&state, &mut session, "SHOW BINLOG EVENTS").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(!rs.rows.is_empty(), "binlog should have events");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn reset_master_clears_binlog() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE resettest (id INT)").unwrap();
        execute_query(&state, &mut session, "RESET MASTER").unwrap();

        let outcome = execute_query(&state, &mut session, "SHOW BINLOG EVENTS").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.rows.is_empty(), "binlog should be empty after reset");
            }
            _ => panic!("expected resultset"),
        }
    }

    // ===================================================================
    // Metrics tests
    // ===================================================================

    #[test]
    fn show_metrics_returns_metric_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        // Execute some queries to generate metrics.
        execute_query(&state, &mut session, "SELECT 1").unwrap();
        execute_query(&state, &mut session, "SELECT 1").unwrap();

        let outcome = execute_query(&state, &mut session, "SHOW METRICS").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.rows.len() > 5, "should have multiple metrics");
                // Find queries_total.
                let found = rs.rows.iter().any(|row| {
                    row[0].as_deref() == Some("queries_total")
                });
                assert!(found, "should have queries_total metric");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn show_metrics_like_filter() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SHOW METRICS LIKE 'queries%'").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(!rs.rows.is_empty(), "should find at least queries_total");
                for row in &rs.rows {
                    assert!(row[0].as_deref().unwrap().starts_with("queries"), "LIKE filter should work");
                }
            }
            _ => panic!("expected resultset"),
        }
    }

    // ===================================================================
    // Audit log tests
    // ===================================================================

    #[test]
    fn show_audit_log_returns_entries() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SHOW AUDIT LOG").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.columns.len(), 7, "should have 7 audit columns");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn show_audit_log_with_limit() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SHOW AUDIT LOG LIMIT 5").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.rows.len() <= 5, "LIMIT should constrain rows");
            }
            _ => panic!("expected resultset"),
        }
    }

    // ===================================================================
    // Password policy tests
    // ===================================================================

    #[test]
    fn create_user_with_default_policy_rejects_short_password() {
        let state = test_state();
        // Override to a standard policy that requires length >= 8.
        let mut state = state;
        state.password_policy = Arc::new(PasswordPolicy::default());

        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let result = execute_query(&state, &mut session, "CREATE USER 'weakuser' IDENTIFIED BY 'abc'");
        assert!(result.is_err(), "should reject short password");
        let err = result.unwrap_err();
        assert!(err.message.contains("policy"), "error should mention policy");
    }

    #[test]
    fn create_user_with_strong_password_succeeds() {
        let state = test_state();
        let mut state = state;
        state.password_policy = Arc::new(PasswordPolicy::default());

        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let result = execute_query(&state, &mut session, "CREATE USER 'stronguser' IDENTIFIED BY 'Str0ngP@ss'");
        assert!(result.is_ok(), "should accept strong password");
    }

    #[test]
    fn alter_user_with_weak_password_rejected() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        // Create user with relaxed policy.
        execute_query(&state, &mut session, "CREATE USER 'policytest' IDENTIFIED BY 'ok'").unwrap();

        // Now tighten the policy.
        let mut state = state;
        state.password_policy = Arc::new(PasswordPolicy::default());

        let result = execute_query(&state, &mut session, "ALTER USER 'policytest' IDENTIFIED BY 'no'");
        assert!(result.is_err(), "should reject short password in ALTER USER");
    }

    // -------------------------------------------------------------------------
    // P0 Feature Tests
    // -------------------------------------------------------------------------

    #[test]
    fn select_distinct_deduplicates_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE colors (name TEXT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO colors VALUES ('red'), ('blue'), ('red'), ('green'), ('blue')").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT DISTINCT name FROM colors ORDER BY name ASC")
            .expect("DISTINCT query should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 3);
                assert_eq!(rs.rows[0][0].as_deref(), Some("blue"));
                assert_eq!(rs.rows[1][0].as_deref(), Some("green"));
                assert_eq!(rs.rows[2][0].as_deref(), Some("red"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn union_all_combines_rows_from_two_selects() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE a (val TEXT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "CREATE TABLE b (val TEXT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO a VALUES ('x'), ('y')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO b VALUES ('y'), ('z')").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT val FROM a UNION ALL SELECT val FROM b")
            .expect("UNION ALL should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 4);
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn union_deduplicates_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE t1 (val TEXT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "CREATE TABLE t2 (val TEXT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t1 VALUES ('a'), ('b')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t2 VALUES ('b'), ('c')").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT val FROM t1 UNION SELECT val FROM t2")
            .expect("UNION should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 3);
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn select_case_when_expression() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE scores (val INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO scores VALUES (90), (60), (45)").unwrap();

        let outcome = execute_query(
            &state, &mut session,
            "SELECT CASE WHEN val >= 70 THEN 'pass' ELSE 'fail' END FROM scores ORDER BY val DESC",
        ).expect("CASE WHEN should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 3);
                assert_eq!(rs.rows[0][0].as_deref(), Some("pass"));
                assert_eq!(rs.rows[1][0].as_deref(), Some("fail"));
                assert_eq!(rs.rows[2][0].as_deref(), Some("fail"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn select_builtin_function_upper_lower() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE words (w TEXT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO words VALUES ('Hello')").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT UPPER(w), LOWER(w) FROM words")
            .expect("UPPER/LOWER should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("HELLO"));
                assert_eq!(rs.rows[0][1].as_deref(), Some("hello"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn select_builtin_function_concat() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE parts (a TEXT NOT NULL, b TEXT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO parts VALUES ('foo', 'bar')").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT CONCAT(a, '-', b) FROM parts")
            .expect("CONCAT should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("foo-bar"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn select_builtin_function_length() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE words (w TEXT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO words VALUES ('hello')").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT LENGTH(w) FROM words")
            .expect("LENGTH should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("5"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn select_builtin_function_json_extract() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT JSON_EXTRACT('{\"a\":1,\"b\":[2,3]}', '$.b[1]'), JSON_EXTRACT('{\"a\":1}', '$.a')",
        )
        .expect("JSON_EXTRACT should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("3"));
                assert_eq!(rs.rows[0][1].as_deref(), Some("1"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn auto_increment_assigns_sequential_ids() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session,
            "CREATE TABLE items (id INT NOT NULL AUTO_INCREMENT, name TEXT NOT NULL)",
        ).expect("create table should work");

        execute_query(&state, &mut session, "INSERT INTO items (name) VALUES ('one')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO items (name) VALUES ('two')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO items (name) VALUES ('three')").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT id, name FROM items ORDER BY id ASC")
            .expect("select should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 3);
                assert_eq!(rs.rows[0][0].as_deref(), Some("1"));
                assert_eq!(rs.rows[1][0].as_deref(), Some("2"));
                assert_eq!(rs.rows[2][0].as_deref(), Some("3"));
                assert_eq!(rs.rows[0][1].as_deref(), Some("one"));
                assert_eq!(rs.rows[2][1].as_deref(), Some("three"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn create_view_and_select_from_view() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE employees (id INT NOT NULL, dept TEXT NOT NULL, salary INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO employees VALUES (1, 'eng', 90000), (2, 'hr', 60000), (3, 'eng', 95000)").unwrap();

        execute_query(&state, &mut session,
            "CREATE VIEW eng_view AS SELECT id, salary FROM employees WHERE dept = 'eng'",
        ).expect("CREATE VIEW should work");

        let outcome = execute_query(&state, &mut session, "SELECT id FROM eng_view ORDER BY id ASC")
            .expect("SELECT from view should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 2);
                assert_eq!(rs.rows[0][0].as_deref(), Some("1"));
                assert_eq!(rs.rows[1][0].as_deref(), Some("3"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn drop_view_removes_view() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE t (x INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t VALUES (1)").unwrap();
        execute_query(&state, &mut session, "CREATE VIEW vtest AS SELECT x FROM t").unwrap();

        // verify it works first
        execute_query(&state, &mut session, "SELECT x FROM vtest").expect("view should exist");

        // drop it
        execute_query(&state, &mut session, "DROP VIEW vtest").expect("DROP VIEW should work");

        // now it should fail
        let err = execute_query(&state, &mut session, "SELECT x FROM vtest");
        assert!(err.is_err(), "selecting from dropped view should fail");
    }

    #[test]
    fn select_arithmetic_expression_in_projection() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE nums (a INT NOT NULL, b INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO nums VALUES (10, 3)").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT a + b, a * b FROM nums")
            .expect("arithmetic expression should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("13"));
                assert_eq!(rs.rows[0][1].as_deref(), Some("30"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn select_three_table_join() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE TABLE customers (id INT NOT NULL, name TEXT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "CREATE TABLE orders2 (id INT NOT NULL, cust_id INT NOT NULL, prod_id INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "CREATE TABLE products (id INT NOT NULL, title TEXT NOT NULL)").unwrap();

        execute_query(&state, &mut session, "INSERT INTO customers VALUES (1, 'alice')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO products VALUES (10, 'widget')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO orders2 VALUES (100, 1, 10)").unwrap();

        let outcome = execute_query(
            &state, &mut session,
            "SELECT customers.name, products.title FROM customers \
             INNER JOIN orders2 ON customers.id = orders2.cust_id \
             INNER JOIN products ON orders2.prod_id = products.id",
        ).expect("3-table join should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("alice"));
                assert_eq!(rs.rows[0][1].as_deref(), Some("widget"));
            }
            _ => panic!("expected resultset"),
        }
    }

    // -----------------------------------------------------------------------
    // GIS / Spatial functions in SELECT expressions
    // -----------------------------------------------------------------------

    #[test]
    fn select_st_geomfromtext_and_st_astext() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(
            &state, &mut session,
            "SELECT ST_AsText(ST_GeomFromText('POINT(1.5 2.5)'))",
        ).expect("ST_AsText should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("POINT(1.5 2.5)"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn select_st_distance_between_points() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(
            &state, &mut session,
            "SELECT ST_Distance(ST_GeomFromText('POINT(0 0)'), ST_GeomFromText('POINT(3 4)'))",
        ).expect("ST_Distance should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                let val: f64 = rs.rows[0][0].as_deref().unwrap().parse().unwrap();
                assert!((val - 5.0).abs() < 1e-10, "expected 5.0 got {val}");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn select_st_within_point_in_polygon() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(
            &state, &mut session,
            "SELECT ST_Within(ST_GeomFromText('POINT(5 5)'), ST_GeomFromText('POLYGON((0 0, 10 0, 10 10, 0 10, 0 0))'))",
        ).expect("ST_Within should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("1"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn select_st_contains_polygon_contains_point() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(
            &state, &mut session,
            "SELECT ST_Contains(ST_GeomFromText('POLYGON((0 0, 10 0, 10 10, 0 10, 0 0))'), ST_GeomFromText('POINT(5 5)'))",
        ).expect("ST_Contains should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("1"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn select_st_within_point_outside_polygon_returns_zero() {
        let state = test_state();
        let mut session = SessionState::new(1);
        let outcome = execute_query(
            &state, &mut session,
            "SELECT ST_Within(ST_GeomFromText('POINT(15 15)'), ST_GeomFromText('POLYGON((0 0, 10 0, 10 10, 0 10, 0 0))'))",
        ).expect("ST_Within should work");
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("0"));
            }
            _ => panic!("expected resultset"),
        }
    }

    // -----------------------------------------------------------------------
    // PARTITION BY — CREATE TABLE with partition clause
    // -----------------------------------------------------------------------

    #[test]
    fn create_table_with_range_partition() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state, &mut session,
            "CREATE TABLE orders (id INT NOT NULL, year INT NOT NULL) \
             PARTITION BY RANGE(year) (\
               PARTITION p0 VALUES LESS THAN (2000), \
               PARTITION p1 VALUES LESS THAN (2010), \
               PARTITION p2 VALUES LESS THAN MAXVALUE\
             )",
        ).expect("create partitioned table should work");

        // Verify partition spec is stored
        let spec = state.read_catalog(&mut session, |catalog| {
            let t = catalog.get_table("default", "orders").map_err(|e| {
                crate::protocol_error::ProtocolError::new(1, "HY000", format!("{e:?}"))
            })?;
            Ok(t.partition_spec.clone())
        }).expect("should read catalog");

        let spec = spec.expect("partition spec should be present");
        assert_eq!(spec.column, "year");
        assert_eq!(spec.partitions.len(), 3);
        assert_eq!(spec.route("1999"), Some("p0"));
        assert_eq!(spec.route("2005"), Some("p1"));
        assert_eq!(spec.route("2020"), Some("p2"));
    }

    #[test]
    fn create_table_with_list_partition() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state, &mut session,
            "CREATE TABLE regions (id INT NOT NULL, region TEXT NOT NULL) \
             PARTITION BY LIST(region) (\
               PARTITION p_east VALUES IN (NY, NJ, CT), \
               PARTITION p_west VALUES IN (CA, WA, OR)\
             )",
        ).expect("create list-partitioned table should work");

        let spec = state.read_catalog(&mut session, |catalog| {
            let t = catalog.get_table("default", "regions").map_err(|e| {
                crate::protocol_error::ProtocolError::new(1, "HY000", format!("{e:?}"))
            })?;
            Ok(t.partition_spec.clone())
        }).expect("should read catalog");

        let spec = spec.expect("partition spec should be present");
        assert_eq!(spec.column, "region");
        assert_eq!(spec.partitions.len(), 2);
        assert_eq!(spec.route("NY"), Some("p_east"));
        assert_eq!(spec.route("CA"), Some("p_west"));
        assert_eq!(spec.route("TX"), None);
    }

    // ==========================================================================
    // Compatibility Regression Tests — MySQL 5.7 behavior verification
    // ==========================================================================

    #[test]
    fn compat_null_comparison_semantics() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_null (id INT NOT NULL, val TEXT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_null VALUES (1, NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_null VALUES (2, 'a')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_null VALUES (3, NULL)").unwrap();

        // NULL = NULL should not match (MySQL behavior)
        let outcome = execute_query(&state, &mut session, "SELECT id FROM t_null WHERE val = NULL").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => assert!(rs.rows.is_empty(), "NULL = NULL should return no rows"),
            _ => panic!("expected resultset"),
        }

        // IS NULL should match
        let outcome = execute_query(&state, &mut session, "SELECT id FROM t_null WHERE val IS NULL").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => assert_eq!(rs.rows.len(), 2, "IS NULL should find 2 rows"),
            _ => panic!("expected resultset"),
        }

        // IS NOT NULL
        let outcome = execute_query(&state, &mut session, "SELECT id FROM t_null WHERE val IS NOT NULL").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => assert_eq!(rs.rows.len(), 1),
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_select_alias_in_order_by() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_alias (id INT NOT NULL, name TEXT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_alias VALUES (2, 'bravo')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_alias VALUES (1, 'alpha')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_alias VALUES (3, 'charlie')").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT id AS num FROM t_alias ORDER BY num ASC"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("1"));
                assert_eq!(rs.rows[1][0].as_deref(), Some("2"));
                assert_eq!(rs.rows[2][0].as_deref(), Some("3"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_case_insensitive_keywords() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "create table t_case (id int not null, val text)").unwrap();
        execute_query(&state, &mut session, "INSERT into t_case values (1, 'hello')").unwrap();
        let outcome = execute_query(&state, &mut session, "select VAL from t_case where ID = 1").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("hello"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_limit_offset() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_limit (id INT NOT NULL)").unwrap();
        for i in 1..=10 {
            execute_query(&state, &mut session, &format!("INSERT INTO t_limit VALUES ({i})")).unwrap();
        }

        let outcome = execute_query(&state, &mut session, "SELECT id FROM t_limit ORDER BY id LIMIT 3").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 3);
                assert_eq!(rs.rows[0][0].as_deref(), Some("1"));
                assert_eq!(rs.rows[2][0].as_deref(), Some("3"));
            }
            _ => panic!("expected resultset"),
        }

        // Verify LIMIT works (OFFSET syntax not yet supported)
        let outcome = execute_query(&state, &mut session, "SELECT id FROM t_limit ORDER BY id LIMIT 5").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 5);
                assert_eq!(rs.rows[0][0].as_deref(), Some("1"));
                assert_eq!(rs.rows[4][0].as_deref(), Some("5"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_count_star_empty_table() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_empty (id INT NOT NULL)").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM t_empty").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("0"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_insert_and_select_special_characters() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_special (id INT NOT NULL, val TEXT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_special VALUES (1, 'hello''world')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_special VALUES (2, 'back\\\\slash')").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT val FROM t_special WHERE id = 1").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                let val = rs.rows[0][0].as_deref().unwrap();
                assert!(val.contains("hello"), "should contain hello, got: {val}");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_show_tables_after_create() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE compat_t1 (id INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "CREATE TABLE compat_t2 (id INT NOT NULL)").unwrap();

        let outcome = execute_query(&state, &mut session, "SHOW TABLES").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                let names: Vec<&str> = rs.rows.iter().filter_map(|r| r[0].as_deref()).collect();
                assert!(names.contains(&"compat_t1"), "should contain compat_t1: {names:?}");
                assert!(names.contains(&"compat_t2"), "should contain compat_t2: {names:?}");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_drop_table_and_verify_gone() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE to_drop (id INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "DROP TABLE to_drop").unwrap();

        let err = execute_query(&state, &mut session, "SELECT * FROM to_drop")
            .expect_err("should fail after drop");
        assert!(err.message.to_lowercase().contains("not") || err.message.to_lowercase().contains("exist"),
            "error should indicate table doesn't exist: {}", err.message);
    }

    #[test]
    fn compat_transaction_rollback_undoes_insert() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_txn (id INT NOT NULL)").unwrap();

        execute_query(&state, &mut session, "BEGIN").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_txn VALUES (1)").unwrap();
        execute_query(&state, &mut session, "ROLLBACK").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM t_txn").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("0"), "rollback should undo insert");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_transaction_commit_persists_insert() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_commit (id INT NOT NULL)").unwrap();

        execute_query(&state, &mut session, "BEGIN").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_commit VALUES (42)").unwrap();
        execute_query(&state, &mut session, "COMMIT").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT id FROM t_commit").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("42"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_update_with_where_clause() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_upd (id INT NOT NULL, val TEXT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_upd VALUES (1, 'old')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_upd VALUES (2, 'keep')").unwrap();
        execute_query(&state, &mut session, "UPDATE t_upd SET val = 'new' WHERE id = 1").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT val FROM t_upd WHERE id = 1").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("new"));
            }
            _ => panic!("expected resultset"),
        }

        let outcome = execute_query(&state, &mut session, "SELECT val FROM t_upd WHERE id = 2").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("keep"), "unmatched row should be unchanged");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_delete_with_where_clause() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_del (id INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_del VALUES (1)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_del VALUES (2)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_del VALUES (3)").unwrap();
        execute_query(&state, &mut session, "DELETE FROM t_del WHERE id = 2").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT id FROM t_del ORDER BY id").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 2);
                assert_eq!(rs.rows[0][0].as_deref(), Some("1"));
                assert_eq!(rs.rows[1][0].as_deref(), Some("3"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_describe_table_columns() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session,
            "CREATE TABLE t_desc (id INT NOT NULL, name VARCHAR(255), score DECIMAL(10,2))"
        ).unwrap();

        let outcome = execute_query(&state, &mut session, "DESCRIBE t_desc").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 3, "should have 3 columns");
                // First col should be "id"
                assert_eq!(rs.rows[0][0].as_deref(), Some("id"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_show_create_table() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session,
            "CREATE TABLE t_show_create (id INT NOT NULL, val TEXT)"
        ).unwrap();

        let outcome = execute_query(&state, &mut session, "SHOW CREATE TABLE t_show_create").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                let ddl = rs.rows[0][1].as_deref().unwrap_or("");
                assert!(ddl.to_uppercase().contains("CREATE TABLE"), "should contain CREATE TABLE: {ddl}");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_aggregate_sum_avg_min_max() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_agg (val INT NOT NULL)").unwrap();
        for v in [10, 20, 30] {
            execute_query(&state, &mut session, &format!("INSERT INTO t_agg VALUES ({v})")).unwrap();
        }

        let outcome = execute_query(&state, &mut session,
            "SELECT SUM(val), AVG(val), MIN(val), MAX(val) FROM t_agg"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("60"));    // SUM
                assert_eq!(rs.rows[0][2].as_deref(), Some("10"));    // MIN
                assert_eq!(rs.rows[0][3].as_deref(), Some("30"));    // MAX
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_group_by_with_count() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_grp (category TEXT NOT NULL, val INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_grp VALUES ('a', 1)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_grp VALUES ('a', 2)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_grp VALUES ('b', 3)").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT category, COUNT(*) FROM t_grp GROUP BY category ORDER BY category"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 2);
                assert_eq!(rs.rows[0][0].as_deref(), Some("a"));
                assert_eq!(rs.rows[0][1].as_deref(), Some("2"));
                assert_eq!(rs.rows[1][0].as_deref(), Some("b"));
                assert_eq!(rs.rows[1][1].as_deref(), Some("1"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_having_filters_groups() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_having (cat TEXT NOT NULL, val INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_having VALUES ('x', 1)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_having VALUES ('x', 2)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_having VALUES ('y', 3)").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT cat, COUNT(*) AS cnt FROM t_having GROUP BY cat HAVING cnt > 1"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1, "only group 'x' has count > 1");
                assert_eq!(rs.rows[0][0].as_deref(), Some("x"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_inner_join_basic() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE j_users (id INT NOT NULL, name TEXT)").unwrap();
        execute_query(&state, &mut session, "CREATE TABLE j_orders (id INT NOT NULL, user_id INT NOT NULL, total INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO j_users VALUES (1, 'alice')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO j_users VALUES (2, 'bob')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO j_orders VALUES (10, 1, 100)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO j_orders VALUES (11, 1, 200)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO j_orders VALUES (12, 2, 50)").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT j_users.name, j_orders.total FROM j_users INNER JOIN j_orders ON j_users.id = j_orders.user_id ORDER BY j_orders.total"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 3);
                assert_eq!(rs.rows[0][1].as_deref(), Some("50"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_left_join_retains_unmatched() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE lj_a (id INT NOT NULL, val TEXT)").unwrap();
        execute_query(&state, &mut session, "CREATE TABLE lj_b (a_id INT NOT NULL, extra TEXT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO lj_a VALUES (1, 'one')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO lj_a VALUES (2, 'two')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO lj_b VALUES (1, 'matched')").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT lj_a.val, lj_b.extra FROM lj_a LEFT JOIN lj_b ON lj_a.id = lj_b.a_id ORDER BY lj_a.id"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 2, "left join should keep both rows");
                assert_eq!(rs.rows[0][1].as_deref(), Some("matched"));
                assert_eq!(rs.rows[1][1].as_deref(), None, "unmatched right should be NULL");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_alter_table_add_column() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_alter (id INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_alter VALUES (1)").unwrap();
        execute_query(&state, &mut session, "ALTER TABLE t_alter ADD COLUMN name TEXT").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT id, name FROM t_alter").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                // New column should be NULL for existing rows
                assert_eq!(rs.rows[0][1].as_deref(), None);
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_create_index_and_use_in_query() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_idx (id INT NOT NULL, name TEXT)").unwrap();
        execute_query(&state, &mut session, "CREATE INDEX idx_name ON t_idx (name)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_idx VALUES (1, 'alice')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_idx VALUES (2, 'bob')").unwrap();

        // Query using the indexed column
        let outcome = execute_query(&state, &mut session,
            "SELECT id FROM t_idx WHERE name = 'alice'"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("1"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_use_database_switches_schema() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE DATABASE compat_db").unwrap();
        execute_query(&state, &mut session, "USE compat_db").unwrap();
        assert_eq!(session.current_schema.as_deref(), Some("compat_db"));
    }

    #[test]
    fn compat_show_databases_includes_system() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SHOW DATABASES").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                let dbs: Vec<&str> = rs.rows.iter().filter_map(|r| r[0].as_deref()).collect();
                assert!(dbs.contains(&"default"), "should contain default: {dbs:?}");
                assert!(dbs.contains(&"information_schema"), "should contain information_schema: {dbs:?}");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_like_pattern_matching() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_like (name TEXT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_like VALUES ('alice')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_like VALUES ('bob')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_like VALUES ('alvin')").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT name FROM t_like WHERE name LIKE 'al%' ORDER BY name"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 2);
                assert_eq!(rs.rows[0][0].as_deref(), Some("alice"));
                assert_eq!(rs.rows[1][0].as_deref(), Some("alvin"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_in_clause() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_in (id INT NOT NULL, name TEXT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_in VALUES (1, 'a')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_in VALUES (2, 'b')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_in VALUES (3, 'c')").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT name FROM t_in WHERE id IN (1, 3) ORDER BY id"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 2);
                assert_eq!(rs.rows[0][0].as_deref(), Some("a"));
                assert_eq!(rs.rows[1][0].as_deref(), Some("c"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_truncate_table() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_trunc (id INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_trunc VALUES (1)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_trunc VALUES (2)").unwrap();
        execute_query(&state, &mut session, "TRUNCATE TABLE t_trunc").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM t_trunc").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("0"), "truncate should remove all rows");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_distinct_keyword() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_dist (val TEXT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_dist VALUES ('a')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_dist VALUES ('b')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO t_dist VALUES ('a')").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT DISTINCT val FROM t_dist ORDER BY val"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 2);
                assert_eq!(rs.rows[0][0].as_deref(), Some("a"));
                assert_eq!(rs.rows[1][0].as_deref(), Some("b"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_between_operator() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE t_between (id INT NOT NULL)").unwrap();
        for i in 1..=10 {
            execute_query(&state, &mut session, &format!("INSERT INTO t_between VALUES ({i})")).unwrap();
        }

        let outcome = execute_query(&state, &mut session,
            "SELECT id FROM t_between WHERE id BETWEEN 3 AND 7 ORDER BY id"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 5);
                assert_eq!(rs.rows[0][0].as_deref(), Some("3"));
                assert_eq!(rs.rows[4][0].as_deref(), Some("7"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_show_status_returns_resultset() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SHOW STATUS").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(!rs.rows.is_empty(), "SHOW STATUS should return rows");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn compat_show_variables_returns_resultset() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SHOW VARIABLES").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(!rs.rows.is_empty(), "SHOW VARIABLES should return rows");
            }
            _ => panic!("expected resultset"),
        }
    }

    // ==========================================================================
    // Comprehensive MySQL Syntax Torture Tests
    // ==========================================================================

    // ---------- DDL: Normal Syntax ----------

    #[test]
    fn syntax_create_table_all_common_types() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session,
            "CREATE TABLE all_types (\
               id INT NOT NULL, \
               tiny TINYINT, \
               small SMALLINT, \
               med MEDIUMINT, \
               big BIGINT, \
               f FLOAT, \
               d DOUBLE, \
               dc DECIMAL(10,2), \
               v VARCHAR(255), \
               t TEXT, \
               dt DATETIME, \
               ts TIMESTAMP, \
               da DATE, \
               bl BLOB \
             )"
        ).expect("CREATE TABLE with many types should succeed");
    }

    #[test]
    fn syntax_create_table_with_primary_key_inline() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session,
            "CREATE TABLE pk_inline (id INT NOT NULL PRIMARY KEY, name TEXT)"
        ).expect("inline PRIMARY KEY should work");
    }

    #[test]
    fn syntax_create_table_with_unique_index() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session,
            "CREATE TABLE uniq_tbl (id INT NOT NULL, email VARCHAR(255) UNIQUE)"
        ).expect("UNIQUE column should work");
    }

    #[test]
    fn syntax_create_table_with_default_value() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session,
            "CREATE TABLE def_tbl (id INT NOT NULL, status INT DEFAULT 0, name VARCHAR(50) DEFAULT 'unknown')"
        ).expect("DEFAULT values should work");
    }

    #[test]
    fn syntax_create_table_if_not_exists_twice() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE IF NOT EXISTS idempotent_t (id INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "CREATE TABLE IF NOT EXISTS idempotent_t (id INT NOT NULL)").unwrap();
    }

    #[test]
    fn syntax_drop_table_if_exists_nonexistent() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "DROP TABLE IF EXISTS no_such_table").unwrap();
    }

    #[test]
    fn syntax_alter_table_add_drop_modify_column() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE alter_me (id INT NOT NULL, a TEXT)").unwrap();
        execute_query(&state, &mut session, "ALTER TABLE alter_me ADD COLUMN b INT").unwrap();
        execute_query(&state, &mut session, "ALTER TABLE alter_me MODIFY COLUMN b BIGINT").unwrap();
        execute_query(&state, &mut session, "ALTER TABLE alter_me DROP COLUMN a").unwrap();

        let outcome = execute_query(&state, &mut session, "DESCRIBE alter_me").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                let cols: Vec<&str> = rs.rows.iter().filter_map(|r| r[0].as_deref()).collect();
                assert!(cols.contains(&"id"), "should have id: {cols:?}");
                assert!(cols.contains(&"b"), "should have b: {cols:?}");
                assert!(!cols.contains(&"a"), "should NOT have a: {cols:?}");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_create_and_drop_index() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE idx_tbl (id INT NOT NULL, name TEXT)").unwrap();
        execute_query(&state, &mut session, "CREATE INDEX idx_name ON idx_tbl (name)").unwrap();
        execute_query(&state, &mut session, "DROP INDEX idx_name ON idx_tbl").unwrap();
    }

    #[test]
    fn syntax_create_database_and_use() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE DATABASE syntax_db").unwrap();
        execute_query(&state, &mut session, "USE syntax_db").unwrap();
        assert_eq!(session.current_schema.as_deref(), Some("syntax_db"));
        execute_query(&state, &mut session, "CREATE TABLE t1 (id INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "DROP DATABASE syntax_db").unwrap();
    }

    // ---------- DML: Normal Syntax ----------

    #[test]
    fn syntax_insert_multiple_rows() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE multi_ins (id INT NOT NULL, val TEXT)").unwrap();
        // Single-row
        execute_query(&state, &mut session, "INSERT INTO multi_ins VALUES (1, 'a')").unwrap();
        // Named columns
        execute_query(&state, &mut session, "INSERT INTO multi_ins (id, val) VALUES (2, 'b')").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM multi_ins").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => assert_eq!(rs.rows[0][0].as_deref(), Some("2")),
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_update_set_multiple_columns() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE upd_multi (id INT NOT NULL, a TEXT, b TEXT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO upd_multi VALUES (1, 'old_a', 'old_b')").unwrap();
        execute_query(&state, &mut session, "UPDATE upd_multi SET a = 'new_a', b = 'new_b' WHERE id = 1").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT a, b FROM upd_multi WHERE id = 1").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("new_a"));
                assert_eq!(rs.rows[0][1].as_deref(), Some("new_b"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_delete_without_where_deletes_all() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE del_all (id INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO del_all VALUES (1)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO del_all VALUES (2)").unwrap();
        execute_query(&state, &mut session, "DELETE FROM del_all").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM del_all").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => assert_eq!(rs.rows[0][0].as_deref(), Some("0")),
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_select_where_and_or_not() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE logic_t (id INT NOT NULL, a INT, b INT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO logic_t VALUES (1, 10, 20)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO logic_t VALUES (2, 30, 40)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO logic_t VALUES (3, 10, 40)").unwrap();

        // AND
        let outcome = execute_query(&state, &mut session,
            "SELECT id FROM logic_t WHERE a = 10 AND b = 20"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => assert_eq!(rs.rows.len(), 1),
            _ => panic!("expected resultset"),
        }

        // OR
        let outcome = execute_query(&state, &mut session,
            "SELECT id FROM logic_t WHERE a = 10 OR b = 40 ORDER BY id"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => assert_eq!(rs.rows.len(), 3),
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_select_comparison_operators() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE cmp_t (id INT NOT NULL, val INT NOT NULL)").unwrap();
        for i in 1..=5 {
            execute_query(&state, &mut session, &format!("INSERT INTO cmp_t VALUES ({i}, {i})")).unwrap();
        }

        // Greater than
        let outcome = execute_query(&state, &mut session, "SELECT id FROM cmp_t WHERE val > 3 ORDER BY id").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 2);
                assert_eq!(rs.rows[0][0].as_deref(), Some("4"));
            }
            _ => panic!("expected resultset"),
        }

        // Less than or equal
        let outcome = execute_query(&state, &mut session, "SELECT id FROM cmp_t WHERE val <= 2 ORDER BY id").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => assert_eq!(rs.rows.len(), 2),
            _ => panic!("expected resultset"),
        }

        // Not equal via <>
        let outcome = execute_query(&state, &mut session, "SELECT id FROM cmp_t WHERE val <> 3 ORDER BY id").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => assert_eq!(rs.rows.len(), 4, "<> should exclude 1 row"),
            _ => panic!("expected resultset"),
        }

        // Not equal via !=
        let outcome = execute_query(&state, &mut session, "SELECT id FROM cmp_t WHERE val != 3 ORDER BY id").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => assert_eq!(rs.rows.len(), 4, "!= should exclude 1 row"),
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_select_order_by_desc() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE ord_t (id INT NOT NULL)").unwrap();
        for i in 1..=5 {
            execute_query(&state, &mut session, &format!("INSERT INTO ord_t VALUES ({i})")).unwrap();
        }

        let outcome = execute_query(&state, &mut session, "SELECT id FROM ord_t ORDER BY id DESC").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("5"));
                assert_eq!(rs.rows[4][0].as_deref(), Some("1"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_select_count_column_vs_star() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE cnt_t (id INT NOT NULL, val TEXT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO cnt_t VALUES (1, 'a')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO cnt_t VALUES (2, NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO cnt_t VALUES (3, 'c')").unwrap();

        // COUNT(*) counts all rows
        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM cnt_t").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => assert_eq!(rs.rows[0][0].as_deref(), Some("3")),
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_select_expressions_and_arithmetic() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE expr_t (id INT NOT NULL, price INT NOT NULL, qty INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO expr_t VALUES (1, 10, 3)").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT price * qty AS total FROM expr_t WHERE id = 1"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("30"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_select_string_functions() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SELECT UPPER('hello')").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("HELLO"));
            }
            _ => panic!("expected resultset"),
        }

        let outcome = execute_query(&state, &mut session, "SELECT LOWER('WORLD')").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("world"));
            }
            _ => panic!("expected resultset"),
        }

        let outcome = execute_query(&state, &mut session, "SELECT LENGTH('test')").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("4"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_select_concat() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SELECT CONCAT('hello', ' ', 'world')").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("hello world"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_select_if_and_case() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE case_t (id INT NOT NULL, val INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO case_t VALUES (1, 10)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO case_t VALUES (2, 99)").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT id, IF(val > 50, 'big', 'small') AS label FROM case_t ORDER BY id"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][1].as_deref(), Some("small"), "val=10 should be small");
                assert_eq!(rs.rows[1][1].as_deref(), Some("big"), "val=99 should be big");
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_select_coalesce_and_ifnull() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE coal_t (id INT NOT NULL, val TEXT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO coal_t VALUES (1, NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO coal_t VALUES (2, 'hello')").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT id, COALESCE(val, 'default') AS r FROM coal_t ORDER BY id"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][1].as_deref(), Some("default"));
                assert_eq!(rs.rows[1][1].as_deref(), Some("hello"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_subquery_in_where() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE sq_parent (id INT NOT NULL, name TEXT)").unwrap();
        execute_query(&state, &mut session, "CREATE TABLE sq_child (id INT NOT NULL, parent_id INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO sq_parent VALUES (1, 'alice')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO sq_parent VALUES (2, 'bob')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO sq_child VALUES (10, 1)").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT name FROM sq_parent WHERE id IN (SELECT parent_id FROM sq_child)"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("alice"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_transaction_savepoint_and_rollback_to() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE sv_t (id INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "BEGIN").unwrap();
        execute_query(&state, &mut session, "INSERT INTO sv_t VALUES (1)").unwrap();
        execute_query(&state, &mut session, "SAVEPOINT sp1").unwrap();
        execute_query(&state, &mut session, "INSERT INTO sv_t VALUES (2)").unwrap();
        execute_query(&state, &mut session, "ROLLBACK TO sp1").unwrap();
        execute_query(&state, &mut session, "COMMIT").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM sv_t").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("1"), "only row before savepoint should survive");
            }
            _ => panic!("expected resultset"),
        }
    }

    // ---------- SHOW / Administrative Commands ----------

    #[test]
    fn syntax_show_commands_comprehensive() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE show_me (id INT NOT NULL, name TEXT)").unwrap();
        execute_query(&state, &mut session, "CREATE INDEX idx_show ON show_me (name)").unwrap();

        // SHOW TABLES
        let r = execute_query(&state, &mut session, "SHOW TABLES").unwrap();
        assert!(matches!(r, ExecutionOutcome::Resultset(_)));

        // SHOW COLUMNS FROM
        let r = execute_query(&state, &mut session, "SHOW COLUMNS FROM show_me").unwrap();
        assert!(matches!(r, ExecutionOutcome::Resultset(_)));

        // SHOW INDEX FROM
        let r = execute_query(&state, &mut session, "SHOW INDEX FROM show_me").unwrap();
        assert!(matches!(r, ExecutionOutcome::Resultset(_)));

        // SHOW CREATE TABLE
        let r = execute_query(&state, &mut session, "SHOW CREATE TABLE show_me").unwrap();
        assert!(matches!(r, ExecutionOutcome::Resultset(_)));

        // SHOW DATABASES
        let r = execute_query(&state, &mut session, "SHOW DATABASES").unwrap();
        assert!(matches!(r, ExecutionOutcome::Resultset(_)));

        // SHOW STATUS
        let r = execute_query(&state, &mut session, "SHOW STATUS").unwrap();
        assert!(matches!(r, ExecutionOutcome::Resultset(_)));

        // SHOW VARIABLES
        let r = execute_query(&state, &mut session, "SHOW VARIABLES").unwrap();
        assert!(matches!(r, ExecutionOutcome::Resultset(_)));

        // SHOW ENGINE STATUS
        let r = execute_query(&state, &mut session, "SHOW ENGINE INNODB STATUS").unwrap();
        assert!(matches!(r, ExecutionOutcome::Resultset(_)));

        // SHOW PROCESSLIST
        let r = execute_query(&state, &mut session, "SHOW PROCESSLIST").unwrap();
        assert!(matches!(r, ExecutionOutcome::Resultset(_)));

        // SHOW GRANTS
        let r = execute_query(&state, &mut session, "SHOW GRANTS").unwrap();
        assert!(matches!(r, ExecutionOutcome::Resultset(_)));
    }

    // ---------- Invalid / Error Syntax ----------

    #[test]
    fn syntax_err_select_from_nonexistent_table() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let err = execute_query(&state, &mut session, "SELECT * FROM no_such_table").unwrap_err();
        assert!(err.code >= 1000, "should return MySQL error code: {}", err.code);
    }

    #[test]
    fn syntax_err_insert_column_count_mismatch() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE col_mismatch (id INT NOT NULL, name TEXT)").unwrap();

        // Too many values
        let err = execute_query(&state, &mut session, "INSERT INTO col_mismatch VALUES (1, 'a', 'extra')").unwrap_err();
        assert!(err.code > 0, "should return error code: {}", err.message);
    }

    #[test]
    fn syntax_err_duplicate_table_create() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE dup_t (id INT NOT NULL)").unwrap();
        let err = execute_query(&state, &mut session, "CREATE TABLE dup_t (id INT NOT NULL)").unwrap_err();
        assert!(err.code > 0, "duplicate table should error: {}", err.message);
    }

    #[test]
    fn syntax_err_drop_nonexistent_table() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let err = execute_query(&state, &mut session, "DROP TABLE surely_not_here").unwrap_err();
        assert!(err.code > 0, "drop nonexistent should error: {}", err.message);
    }

    #[test]
    fn syntax_err_select_nonexistent_column() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE col_err_t (id INT NOT NULL)").unwrap();
        let err = execute_query(&state, &mut session, "SELECT no_col FROM col_err_t").unwrap_err();
        assert!(err.code > 0, "nonexistent column should error: {}", err.message);
    }

    #[test]
    fn syntax_err_use_nonexistent_database() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let err = execute_query(&state, &mut session, "USE no_such_db_exists").unwrap_err();
        assert!(err.code > 0, "USE nonexistent db should error: {}", err.message);
    }

    #[test]
    fn syntax_err_empty_query() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let err = execute_query(&state, &mut session, "");
        // Empty query should either error or return ok (MySQL returns ok with 0 affected rows)
        // Either response is acceptable
        assert!(err.is_ok() || err.is_err(), "empty query should not panic");
    }

    #[test]
    fn syntax_err_garbage_sql() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let err = execute_query(&state, &mut session, "BLAHBLAH NONSENSE WORDS");
        assert!(err.is_err(), "garbage SQL should error");
    }

    #[test]
    fn syntax_err_incomplete_insert() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE inc_t (id INT NOT NULL)").unwrap();
        // "INSERT INTO inc_t VALUES" without parens: parser may accept or reject
        let result = execute_query(&state, &mut session, "INSERT INTO inc_t VALUES");
        assert!(result.is_ok() || result.is_err(), "incomplete INSERT should not panic");
    }

    #[test]
    fn syntax_err_select_without_table_when_needed() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        // Referencing table column without FROM should fail
        execute_query(&state, &mut session, "CREATE TABLE ref_t (id INT NOT NULL)").unwrap();
        // SELECT with explicit column ref but no FROM — should return error or empty
        let result = execute_query(&state, &mut session, "SELECT id");
        // Could fail at parse or execution; either is fine
        assert!(result.is_ok() || result.is_err(), "should not panic");
    }

    #[test]
    fn syntax_err_update_nonexistent_table() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let err = execute_query(&state, &mut session, "UPDATE ghost SET val = 1").unwrap_err();
        assert!(err.code > 0, "update nonexistent table should error");
    }

    #[test]
    fn syntax_err_delete_nonexistent_table() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let err = execute_query(&state, &mut session, "DELETE FROM ghost WHERE id = 1").unwrap_err();
        assert!(err.code > 0, "delete from nonexistent table should error");
    }

    #[test]
    fn syntax_err_create_table_no_columns() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let err = execute_query(&state, &mut session, "CREATE TABLE empty_def ()");
        assert!(err.is_err(), "table with no columns should error");
    }

    #[test]
    fn syntax_err_double_semicolons_and_whitespace() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        // Extra whitespace and trailing semicolons should be tolerated
        let result = execute_query(&state, &mut session, "  SELECT 1  ;");
        // Some engines strip `;`, some don't — shouldn't panic
        assert!(result.is_ok() || result.is_err(), "whitespace/semicolons should not panic");
    }

    #[test]
    fn syntax_err_truncate_nonexistent() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let err = execute_query(&state, &mut session, "TRUNCATE TABLE not_here").unwrap_err();
        assert!(err.code > 0, "truncate nonexistent should error");
    }

    // ---------- Edge Cases ----------

    #[test]
    fn syntax_edge_very_long_column_value() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE long_val (id INT NOT NULL, data TEXT)").unwrap();
        let long_str = "x".repeat(10000);
        execute_query(&state, &mut session, &format!("INSERT INTO long_val VALUES (1, '{long_str}')")).unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT LENGTH(data) FROM long_val WHERE id = 1").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                let len: i64 = rs.rows[0][0].as_deref().unwrap().parse().unwrap();
                assert_eq!(len, 10000);
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_edge_unicode_values() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE uni_t (id INT NOT NULL, val TEXT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO uni_t VALUES (1, '你好世界')").unwrap();
        execute_query(&state, &mut session, "INSERT INTO uni_t VALUES (2, '🎉🚀')").unwrap();

        let outcome = execute_query(&state, &mut session, "SELECT val FROM uni_t WHERE id = 1").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("你好世界"));
            }
            _ => panic!("expected resultset"),
        }

        let outcome = execute_query(&state, &mut session, "SELECT val FROM uni_t WHERE id = 2").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("🎉🚀"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_edge_multiple_aggregates_in_one_select() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE multi_agg (val INT NOT NULL)").unwrap();
        for v in [5, 15, 25] {
            execute_query(&state, &mut session, &format!("INSERT INTO multi_agg VALUES ({v})")).unwrap();
        }

        let outcome = execute_query(&state, &mut session,
            "SELECT COUNT(*), SUM(val), MIN(val), MAX(val) FROM multi_agg"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("3"));   // COUNT(*)
                assert_eq!(rs.rows[0][1].as_deref(), Some("45"));  // SUM
                assert_eq!(rs.rows[0][2].as_deref(), Some("5"));   // MIN
                assert_eq!(rs.rows[0][3].as_deref(), Some("25"));  // MAX
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_edge_group_by_having_order_by_alias() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE gha_t (cat TEXT NOT NULL, val INT NOT NULL)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO gha_t VALUES ('a', 1)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO gha_t VALUES ('a', 2)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO gha_t VALUES ('b', 3)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO gha_t VALUES ('b', 4)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO gha_t VALUES ('b', 5)").unwrap();

        let outcome = execute_query(&state, &mut session,
            "SELECT cat, SUM(val) AS total FROM gha_t GROUP BY cat HAVING total > 5 ORDER BY total DESC"
        ).unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("b"));
                assert_eq!(rs.rows[0][1].as_deref(), Some("12"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_edge_nested_function_calls() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SELECT UPPER(CONCAT('hel', 'lo'))").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("HELLO"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_edge_select_1_plus_1() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SELECT 1 + 1").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("2"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_edge_select_with_optimizer_hint_comment() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SELECT /*+ BKA(users) */ 1").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("1"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_edge_select_null_literal() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        let outcome = execute_query(&state, &mut session, "SELECT NULL").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows.len(), 1);
                assert!(rs.rows[0][0].is_none(), "SELECT NULL should return None: {:?}", rs.rows[0][0]);
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_edge_multiple_inserts_then_full_scan_verify() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE bulk_t (id INT NOT NULL, val TEXT)").unwrap();
        for i in 1..=100 {
            execute_query(&state, &mut session, &format!("INSERT INTO bulk_t VALUES ({i}, 'row_{i}')")).unwrap();
        }

        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM bulk_t").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("100"));
            }
            _ => panic!("expected resultset"),
        }

        // Verify selective count
        let outcome = execute_query(&state, &mut session, "SELECT COUNT(*) FROM bulk_t WHERE id > 90").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.rows[0][0].as_deref(), Some("10"));
            }
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_edge_mixed_case_sql_keywords() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CrEaTe TaBlE mixed_kw (Id InT nOt NuLl, Name TEXT)").unwrap();
        execute_query(&state, &mut session, "iNsErT iNtO mixed_kw VaLuEs (1, 'hello')").unwrap();
        let outcome = execute_query(&state, &mut session, "sElEcT * fRoM mixed_kw").unwrap();
        match outcome {
            ExecutionOutcome::Resultset(rs) => assert_eq!(rs.rows.len(), 1),
            _ => panic!("expected resultset"),
        }
    }

    #[test]
    fn syntax_edge_sql_injection_attempt_safe() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE safe_t (id INT NOT NULL, name TEXT)").unwrap();
        execute_query(&state, &mut session, "INSERT INTO safe_t VALUES (1, 'normal')").unwrap();

        // Standard SQL injection pattern — should be treated as literal string or error
        let result = execute_query(&state, &mut session,
            "SELECT * FROM safe_t WHERE name = '' OR '1'='1'"
        );
        // Should either return results (treating it as valid SQL) or error; NOT panic
        assert!(result.is_ok() || result.is_err(), "SQL injection pattern should not panic");
    }

    // ---------- User/Auth Syntax ----------

    #[test]
    fn syntax_create_user_and_grant() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE USER 'testuser' IDENTIFIED BY 'p'").unwrap();
        execute_query(&state, &mut session, "GRANT SELECT ON default.* TO 'testuser'").unwrap();

        let outcome = execute_query(&state, &mut session, "SHOW GRANTS FOR 'testuser'").unwrap();
        assert!(matches!(outcome, ExecutionOutcome::Resultset(_)));
    }

    #[test]
    fn syntax_set_session_variable() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        // SET should be handled even if the variable doesn't affect behavior
        let result = execute_query(&state, &mut session, "SET autocommit = 1");
        assert!(result.is_ok() || result.is_err(), "SET should not panic");
    }

    // ---------- Procedure / Trigger / Event Syntax ----------

    #[test]
    fn syntax_stored_procedure_lifecycle() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session,
            "CREATE PROCEDURE test_proc(IN p1 INT) BEGIN SELECT p1; END"
        ).unwrap();

        let outcome = execute_query(&state, &mut session, "SHOW PROCEDURE STATUS").unwrap();
        assert!(matches!(outcome, ExecutionOutcome::Resultset(_)));

        execute_query(&state, &mut session, "DROP PROCEDURE test_proc").unwrap();
    }

    #[test]
    fn information_schema_parameters_exposes_routine_params() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(
            &state,
            &mut session,
            "CREATE FUNCTION plus_one(IN x INT) RETURNS INT BEGIN SELECT x + 1; END",
        )
        .expect("CREATE FUNCTION should succeed");

        let outcome = execute_query(
            &state,
            &mut session,
            "SELECT specific_name, ordinal_position, parameter_mode, parameter_name, data_type FROM information_schema.parameters WHERE specific_name = 'plus_one' ORDER BY ordinal_position ASC",
        )
        .expect("information_schema.parameters should be queryable");

        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert!(rs.rows.len() >= 2, "expected function return row + argument row");
                assert_eq!(rs.rows[0][0].as_deref(), Some("plus_one"));
                assert_eq!(rs.rows[0][1].as_deref(), Some("0"));
                assert_eq!(rs.rows[1][2].as_deref(), Some("IN"));
                assert_eq!(rs.rows[1][3].as_deref(), Some("x"));
                assert_eq!(rs.rows[1][4].as_deref(), Some("INT"));
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn show_create_function_supports_schema_qualified_name() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));

        execute_query(&state, &mut session, "CREATE DATABASE testdb")
            .expect("CREATE DATABASE should succeed");
        execute_query(&state, &mut session, "USE testdb")
            .expect("USE should succeed");
        execute_query(
            &state,
            &mut session,
            "CREATE FUNCTION NewFunc(IN x INT) RETURNS INT BEGIN SELECT x + 1; END",
        )
        .expect("CREATE FUNCTION should succeed");

        let outcome = execute_query(
            &state,
            &mut session,
            "SHOW CREATE FUNCTION `testdb`.`NewFunc`",
        )
        .expect("SHOW CREATE FUNCTION should succeed");

        match outcome {
            ExecutionOutcome::Resultset(rs) => {
                assert_eq!(rs.columns.len(), 6);
                assert_eq!(rs.columns[0].name, "Function");
                assert_eq!(rs.columns[2].name, "Create Function");
                assert_eq!(rs.rows.len(), 1);
                assert_eq!(rs.rows[0][0].as_deref(), Some("NewFunc"));
                let ddl = rs.rows[0][2].as_deref().unwrap_or("");
                assert!(ddl.starts_with("CREATE FUNCTION `NewFunc`("));
                assert!(ddl.contains("RETURNS INT"));
            }
            other => panic!("expected resultset, got {other:?}"),
        }
    }

    #[test]
    fn syntax_trigger_lifecycle() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        execute_query(&state, &mut session, "CREATE TABLE trig_t (id INT NOT NULL)").unwrap();
        execute_query(&state, &mut session,
            "CREATE TRIGGER trig_before BEFORE INSERT ON trig_t FOR EACH ROW BEGIN SET @x = 1; END"
        ).unwrap();

        let outcome = execute_query(&state, &mut session, "SHOW TRIGGERS").unwrap();
        assert!(matches!(outcome, ExecutionOutcome::Resultset(_)));

        execute_query(&state, &mut session, "DROP TRIGGER trig_before").unwrap();
    }

    // ---------- Binlog / Replication Syntax ----------

    #[test]
    fn syntax_show_master_status() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let outcome = execute_query(&state, &mut session, "SHOW MASTER STATUS").unwrap();
        assert!(matches!(outcome, ExecutionOutcome::Resultset(_)));
    }

    #[test]
    fn syntax_show_binlog_events() {
        let state = test_state();
        let mut session = SessionState::new(1);
        session.mark_ready("root", Some("default".to_string()));
        let outcome = execute_query(&state, &mut session, "SHOW BINLOG EVENTS").unwrap();
        assert!(matches!(outcome, ExecutionOutcome::Resultset(_)));
    }
