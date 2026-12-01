//! The statement analyzer, driven through the public API.
//!
//! Classification powers Read-Only Profile enforcement (and, later, the
//! destructive-SQL guard), so the cases here are the ones a user can type.

use tafiql_core::{classify, statement_count, StatementKind};

#[test]
fn select_is_a_query() {
    assert_eq!(classify("SELECT * FROM users"), StatementKind::Query);
}

#[test]
fn row_modifying_statements_are_dml_in_any_case() {
    for sql in [
        "INSERT INTO users (name) VALUES ('a')",
        "update users set name = 'b'",
        "Delete From users",
        "MERGE INTO users USING staged ON true WHEN MATCHED THEN DELETE",
        "COPY users FROM '/tmp/users.csv'",
    ] {
        assert_eq!(classify(sql), StatementKind::Dml, "{sql}");
    }
}

#[test]
fn schema_and_privilege_statements_are_ddl() {
    for sql in [
        "CREATE TABLE t (id int)",
        "alter table t add column x int",
        "DROP TABLE t",
        "TRUNCATE t",
        "GRANT SELECT ON t TO bob",
        "REVOKE ALL ON t FROM bob",
        "COMMENT ON TABLE t IS 'x'",
    ] {
        assert_eq!(classify(sql), StatementKind::Ddl, "{sql}");
    }
}

#[test]
fn leading_comments_and_parentheses_are_skipped() {
    let sql = "-- weekly report\n/* nested /* comment */ */\n(DELETE FROM users)";
    assert_eq!(classify(sql), StatementKind::Dml);
}

#[test]
fn a_cte_feeding_a_select_is_a_query() {
    let sql = "WITH recent AS (SELECT * FROM users) SELECT * FROM recent";
    assert_eq!(classify(sql), StatementKind::Query);
}

#[test]
fn a_cte_that_modifies_rows_is_dml() {
    let sql = "WITH gone AS (DELETE FROM users RETURNING id) SELECT count(*) FROM gone";
    assert_eq!(classify(sql), StatementKind::Dml);
}

#[test]
fn keywords_inside_literals_and_quoted_identifiers_do_not_count() {
    let sql = r#"WITH x AS (SELECT 'delete', $tag$ drop $tag$, "update" FROM t) SELECT * FROM x"#;
    assert_eq!(classify(sql), StatementKind::Query);
}

#[test]
fn explain_analyze_is_classified_by_the_statement_it_runs() {
    assert_eq!(
        classify("EXPLAIN ANALYZE DELETE FROM users"),
        StatementKind::Dml
    );
    assert_eq!(
        classify("explain (analyze, buffers) update t set x = 1"),
        StatementKind::Dml
    );
    assert_eq!(classify("EXPLAIN DELETE FROM users"), StatementKind::Query);
}

#[test]
fn select_into_creates_a_table() {
    assert_eq!(
        classify("SELECT * INTO backup FROM users"),
        StatementKind::Ddl
    );
}

#[test]
fn empty_input_is_other() {
    assert_eq!(classify("  -- nothing here\n"), StatementKind::Other);
}

#[test]
fn other_read_only_forms_are_queries() {
    for sql in [
        "VALUES (1), (2)",
        "TABLE users",
        "SHOW work_mem",
        "EXPLAIN SELECT 1",
    ] {
        assert_eq!(classify(sql), StatementKind::Query, "{sql}");
    }
}

#[test]
fn anonymous_code_blocks_and_procedure_calls_count_as_dml() {
    assert_eq!(
        classify("DO $$ BEGIN PERFORM 1; END $$"),
        StatementKind::Dml
    );
    assert_eq!(classify("CALL refresh_stats()"), StatementKind::Dml);
}

#[test]
fn transaction_control_is_its_own_kind() {
    for sql in [
        "BEGIN",
        "begin read write",
        "START TRANSACTION",
        "COMMIT",
        "END",
        "ROLLBACK",
        "ABORT",
        "SAVEPOINT a",
        "RELEASE SAVEPOINT a",
        "PREPARE TRANSACTION 'x'",
        "COMMIT PREPARED 'x'",
    ] {
        assert_eq!(classify(sql), StatementKind::Transaction, "{sql}");
    }
    assert_eq!(classify("PREPARE q AS SELECT 1"), StatementKind::Other);
}

#[test]
fn select_into_inside_a_cte_statement_creates_a_table() {
    let sql = "WITH x AS (SELECT 1 AS id) SELECT * INTO copy FROM x";
    assert_eq!(classify(sql), StatementKind::Ddl);
}

#[test]
fn statements_are_counted_by_top_level_semicolons() {
    assert_eq!(statement_count("SELECT 1"), 1);
    assert_eq!(statement_count("SELECT 1;"), 1);
    assert_eq!(statement_count("SELECT 1;  ;\n"), 1);
    assert_eq!(statement_count("SELECT 1; DELETE FROM t"), 2);
    assert_eq!(statement_count("  -- only a comment\n"), 0);
}

#[test]
fn semicolons_inside_literals_comments_and_bodies_do_not_split() {
    for sql in [
        "SELECT 'a;b'",
        "SELECT \"odd;name\" FROM t",
        "SELECT 1 -- trailing; comment",
        "SELECT /* a; b */ 1",
        "SELECT $$ x; y $$",
        "SELECT $fn$ BEGIN; END $fn$",
        r"SELECT E'it\'s; fine'",
        "DO $$ BEGIN PERFORM 1; PERFORM 2; END $$",
    ] {
        assert_eq!(statement_count(sql), 1, "{sql}");
    }
}
