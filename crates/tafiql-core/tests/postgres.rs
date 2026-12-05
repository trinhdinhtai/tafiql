//! `PgConnection` against a real PostgreSQL started by testcontainers.
//!
//! These need a Docker daemon that runs Linux containers, so they are
//! ignored by default; CI runs them on Linux with `--include-ignored`, and
//! locally `cargo test -p tafiql-core --test postgres -- --include-ignored`
//! does too.

use tafiql_core::{
    open_query, ConnectError, Connection, ConnectionProfile, Opened, PgConnection, QueryError,
    SslMode, StatementKind, TableRef,
};
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::runners::AsyncRunner;
use testcontainers_modules::testcontainers::ContainerAsync;

/// A fresh server plus a profile that reaches it as the `postgres` superuser.
async fn start_postgres() -> (ContainerAsync<Postgres>, ConnectionProfile) {
    let container = Postgres::default().start().await.expect("start postgres");
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let profile = ConnectionProfile {
        name: "test".into(),
        host: "127.0.0.1".into(),
        port,
        user: "postgres".into(),
        database: "postgres".into(),
        sslmode: SslMode::Disable,
        read_only: false,
    };
    (container, profile)
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn a_select_returns_column_names_and_rows_as_text_with_nulls_kept_apart() {
    let (_pg, profile) = start_postgres().await;
    let conn = PgConnection::connect(&profile, Some("postgres"))
        .await
        .unwrap();

    let result = conn
        .run(
            "SELECT 1 AS id, 'Ada' AS name, NULL::text AS note, ''::text AS empty, 2.50::numeric AS price",
            100,
        )
        .await
        .unwrap();

    assert_eq!(result.columns, ["id", "name", "note", "empty", "price"]);
    assert_eq!(
        result.rows.to_vec(),
        vec![vec![
            Some("1".to_string()),
            Some("Ada".to_string()),
            None,
            Some(String::new()),
            Some("2.50".to_string()),
        ]]
    );
    assert!(!result.truncated);
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn a_result_over_the_row_cap_returns_the_first_rows_and_says_it_was_truncated() {
    let (_pg, profile) = start_postgres().await;
    let conn = PgConnection::connect(&profile, Some("postgres"))
        .await
        .unwrap();

    let result = conn
        .run(
            "SELECT n FROM generate_series(1, 5000) AS n ORDER BY n;",
            100,
        )
        .await
        .unwrap();

    assert_eq!(result.rows.len(), 100);
    assert_eq!(result.rows.get(0, 0), Some("1"));
    assert_eq!(result.rows.get(99, 0), Some("100"));
    assert!(result.truncated);
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn ddl_dml_and_utility_statements_run_and_report_rows_affected() {
    let (_pg, profile) = start_postgres().await;
    let conn = PgConnection::connect(&profile, Some("postgres"))
        .await
        .unwrap();

    let created = conn.run("CREATE TABLE t (id int)", 100).await.unwrap();
    assert_eq!(created.columns, Vec::<String>::new());
    assert_eq!(created.rows_affected, None);

    let inserted = conn
        .run("INSERT INTO t SELECT generate_series(1, 3)", 100)
        .await
        .unwrap();
    assert_eq!(inserted.rows_affected, Some(3));

    let returned = conn
        .run("DELETE FROM t WHERE id > 1 RETURNING id", 100)
        .await
        .unwrap();
    assert_eq!(returned.columns, ["id"]);
    assert_eq!(returned.rows.len(), 2);
    assert_eq!(returned.rows_affected, Some(2));

    let shown = conn.run("SHOW server_encoding", 100).await.unwrap();
    assert_eq!(shown.rows.to_vec(), [[Some("UTF8".to_string())]]);
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn query_errors_carry_the_postgres_message_code_and_position() {
    let (_pg, profile) = start_postgres().await;
    let conn = PgConnection::connect(&profile, Some("postgres"))
        .await
        .unwrap();

    let syntax = conn.run("SELECT * FROM nope", 100).await.unwrap_err();
    let QueryError::Database {
        code,
        message,
        position,
        ..
    } = syntax
    else {
        panic!("expected a database error, got {syntax:?}");
    };
    assert_eq!(code, "42P01");
    assert!(message.contains("nope"), "{message}");
    assert_eq!(position, Some(15));

    let runtime = conn.run("SELECT 1 / 0", 100).await.unwrap_err();
    assert!(
        matches!(&runtime, QueryError::Database { code, .. } if code == "22012"),
        "{runtime:?}"
    );

    // A failed statement leaves the connection usable.
    let after = conn.run("SELECT 'still here'", 100).await.unwrap();
    assert_eq!(after.rows.to_vec(), [[Some("still here".to_string())]]);
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn a_wrong_password_or_database_is_reported_as_such() {
    let (_pg, profile) = start_postgres().await;

    let wrong_password = PgConnection::connect(&profile, Some("nope")).await;
    assert!(
        matches!(&wrong_password, Err(ConnectError::AuthFailed { user, .. }) if user == "postgres"),
        "{:?}",
        wrong_password.err()
    );

    let missing_db = ConnectionProfile {
        database: "does_not_exist".into(),
        ..profile
    };
    let unknown = PgConnection::connect(&missing_db, Some("postgres")).await;
    assert!(
        matches!(&unknown, Err(ConnectError::UnknownDatabase { database }) if database == "does_not_exist"),
        "{:?}",
        unknown.err()
    );
}

#[tokio::test]
async fn a_host_with_nothing_listening_is_reported_as_unreachable() {
    let profile = ConnectionProfile {
        name: "nowhere".into(),
        host: "127.0.0.1".into(),
        port: 1,
        user: "postgres".into(),
        database: "postgres".into(),
        sslmode: SslMode::Disable,
        read_only: false,
    };
    let result = PgConnection::connect(&profile, Some("x")).await;
    assert!(
        matches!(&result, Err(ConnectError::Unreachable { port: 1, .. })),
        "{:?}",
        result.err()
    );
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn a_read_only_profile_refuses_dml_and_ddl_and_leaves_the_data_alone() {
    let (_pg, profile) = start_postgres().await;
    let writer = PgConnection::connect(&profile, Some("postgres"))
        .await
        .unwrap();
    writer.run("CREATE TABLE t (id int); ", 100).await.unwrap();
    writer.run("INSERT INTO t VALUES (1)", 100).await.unwrap();

    let read_only = ConnectionProfile {
        read_only: true,
        ..profile
    };
    let reader = PgConnection::connect(&read_only, Some("postgres"))
        .await
        .unwrap();

    for (sql, kind) in [
        ("DELETE FROM t", StatementKind::Dml),
        (
            "WITH d AS (DELETE FROM t RETURNING id) SELECT * FROM d",
            StatementKind::Dml,
        ),
        ("DO $$ BEGIN DELETE FROM t; END $$", StatementKind::Dml),
        ("DROP TABLE t", StatementKind::Ddl),
        ("SELECT * INTO t_copy FROM t", StatementKind::Ddl),
    ] {
        let refused = reader.run(sql, 100).await.unwrap_err();
        assert_eq!(refused, QueryError::ReadOnly { kind }, "{sql}");
    }

    let rows = reader.run("SELECT id FROM t", 100).await.unwrap();
    assert_eq!(rows.rows.to_vec(), [[Some("1".to_string())]]);
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn a_read_only_profile_is_backed_by_a_read_only_session_on_the_server() {
    let (_pg, profile) = start_postgres().await;
    let writer = PgConnection::connect(&profile, Some("postgres"))
        .await
        .unwrap();
    writer.run("CREATE TABLE t (id int)", 100).await.unwrap();
    writer
        .run(
            "CREATE FUNCTION sneaky() RETURNS int LANGUAGE sql \
             AS 'INSERT INTO t VALUES (1) RETURNING id'",
            100,
        )
        .await
        .unwrap();

    let reader = PgConnection::connect(
        &ConnectionProfile {
            read_only: true,
            ..profile
        },
        Some("postgres"),
    )
    .await
    .unwrap();

    // The analyzer sees a plain SELECT; the server still refuses the write.
    let refused = reader.run("SELECT sneaky()", 100).await.unwrap_err();
    assert!(
        matches!(&refused, QueryError::Database { code, .. } if code == "25006"),
        "{refused:?}"
    );
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn error_positions_count_from_the_text_as_typed_including_leading_lines() {
    let (_pg, profile) = start_postgres().await;
    let conn = PgConnection::connect(&profile, Some("postgres"))
        .await
        .unwrap();

    // "nope" starts at character 19: two newlines, two spaces, then
    // "SELECT * FROM " (14 characters).
    let error = conn
        .run("\n\n  SELECT * FROM nope;\n", 100)
        .await
        .unwrap_err();
    assert!(
        matches!(
            &error,
            QueryError::Database {
                position: Some(19),
                ..
            }
        ),
        "{error:?}"
    );
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn a_read_only_profile_cannot_be_talked_out_of_read_only() {
    let (_pg, profile) = start_postgres().await;
    let writer = PgConnection::connect(&profile, Some("postgres"))
        .await
        .unwrap();
    writer.run("CREATE TABLE t (id int)", 100).await.unwrap();
    writer.run("INSERT INTO t VALUES (1)", 100).await.unwrap();

    let reader = PgConnection::connect(
        &ConnectionProfile {
            read_only: true,
            ..profile
        },
        Some("postgres"),
    )
    .await
    .unwrap();

    // Session settings and prepared statements look harmless to the
    // analyzer; the write they smuggle in must still be refused.
    reader
        .run("SET default_transaction_read_only = off", 100)
        .await
        .unwrap();
    reader
        .run("PREPARE wipe AS DELETE FROM t", 100)
        .await
        .unwrap();
    let refused = reader.run("EXECUTE wipe", 100).await.unwrap_err();
    assert!(
        matches!(&refused, QueryError::Database { code, .. } if code == "25006"),
        "{refused:?}"
    );

    let rows = reader.run("SELECT id FROM t", 100).await.unwrap();
    assert_eq!(rows.rows.to_vec(), [[Some("1".to_string())]]);
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn explicit_transaction_control_is_refused_so_runs_never_commit_user_work() {
    let (_pg, profile) = start_postgres().await;
    let conn = PgConnection::connect(&profile, Some("postgres"))
        .await
        .unwrap();

    for sql in [
        "BEGIN",
        "start transaction read write",
        "COMMIT",
        "ROLLBACK",
    ] {
        let refused = conn.run(sql, 100).await.unwrap_err();
        assert_eq!(refused, QueryError::TransactionControl, "{sql}");
    }
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn connect_hands_back_a_database_agnostic_connection() {
    let (_pg, profile) = start_postgres().await;
    let conn: std::sync::Arc<dyn Connection> = tafiql_core::connect(&profile, Some("postgres"))
        .await
        .unwrap();
    let result = conn.run("SELECT 42 AS answer", 10).await.unwrap();
    assert_eq!(result.rows.to_vec(), [[Some("42".to_string())]]);
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn connecting_without_a_password_says_the_password_is_missing() {
    let (_pg, profile) = start_postgres().await;
    let result = PgConnection::connect(&profile, None).await;
    assert!(
        matches!(&result, Err(ConnectError::PasswordMissing { user }) if user == "postgres"),
        "{:?}",
        result.err()
    );
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn a_result_names_each_column_type() {
    let (_pg, profile) = start_postgres().await;
    let conn = PgConnection::connect(&profile, Some("postgres"))
        .await
        .unwrap();

    let result = conn
        .run(
            "SELECT 1 AS id, 'Ada' AS name, true AS ok, 2.5::numeric AS price, now() AS at",
            10,
        )
        .await
        .unwrap();
    assert_eq!(
        result.column_types,
        ["int4", "text", "bool", "numeric", "timestamptz"]
    );
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn several_statements_at_once_are_refused_before_any_of_them_runs() {
    let (_pg, profile) = start_postgres().await;
    let conn = PgConnection::connect(&profile, Some("postgres"))
        .await
        .unwrap();
    conn.run("CREATE TABLE t (id int)", 10).await.unwrap();
    conn.run("INSERT INTO t VALUES (1)", 10).await.unwrap();

    let refused = conn.run("SELECT 1; DELETE FROM t", 10).await.unwrap_err();
    assert_eq!(refused, QueryError::MultipleStatements);

    let rows = conn.run("SELECT id FROM t", 10).await.unwrap();
    assert_eq!(rows.rows.to_vec(), [[Some("1".to_string())]]);
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn an_unqualified_table_is_windowed_from_the_schema_the_search_path_finds() {
    let (_pg, profile) = start_postgres().await;
    let conn: std::sync::Arc<dyn Connection> = std::sync::Arc::new(
        PgConnection::connect(&profile, Some("postgres"))
            .await
            .unwrap(),
    );
    for sql in [
        "CREATE TABLE public.items (id int PRIMARY KEY, label text)",
        "INSERT INTO public.items VALUES (1, 'public')",
        "CREATE SCHEMA app",
        "CREATE TABLE app.items (id int PRIMARY KEY, label text)",
        "INSERT INTO app.items VALUES (1, 'app')",
        "SET search_path = app, public",
    ] {
        conn.run(sql, 1).await.unwrap();
    }

    let Opened::Windowed(mut table) =
        open_query(conn.clone(), "SELECT * FROM items ORDER BY id", 10)
            .await
            .unwrap()
    else {
        panic!("ordered by the primary key: windowed");
    };
    assert_eq!(table.info().table, TableRef::new("app", "items"));
    table.load(0..1).await.unwrap();
    assert_eq!(table.row(0).unwrap().get(1), Some("app"));
}
