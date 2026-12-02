//! The Windowed Fetch engine against a real PostgreSQL started by
//! testcontainers (ADR 0001). Ignored by default like `postgres.rs`; CI
//! runs them on Linux with `--include-ignored`.

use std::sync::Arc;

use tafiql_core::{
    BrowseMode, Connection, ConnectionProfile, QueryError, Sort, SortDirection, SslMode, TableRef,
    WindowedTable,
};
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::runners::AsyncRunner;
use testcontainers_modules::testcontainers::ContainerAsync;
use tokio::sync::{Semaphore, SemaphorePermit};

/// Servers running at once: many simultaneous container starts make a
/// loaded Docker host miss testcontainers' start-up timeout.
static SERVER_SLOTS: Semaphore = Semaphore::const_new(2);

/// A running server; dropping it stops the container and frees its slot.
struct Server {
    _container: ContainerAsync<Postgres>,
    _slot: SemaphorePermit<'static>,
}

/// A fresh server, connected as the `postgres` superuser, with `setup` run.
async fn postgres_with(setup: &str) -> (Server, Arc<dyn Connection>) {
    let slot = SERVER_SLOTS.acquire().await.unwrap();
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
    let conn = tafiql_core::connect(&profile, Some("postgres"))
        .await
        .unwrap();
    for statement in setup.split(';').filter(|s| !s.trim().is_empty()) {
        conn.run(statement, 0).await.expect(statement);
    }
    let server = Server {
        _container: container,
        _slot: slot,
    };
    (server, conn)
}

/// Every row of `table` in browse order, read window by window as a
/// viewport of `viewport` rows scrolls from the top to the end.
async fn scroll_all(table: &mut WindowedTable, viewport: u64) -> Vec<Vec<Option<String>>> {
    let mut all = Vec::new();
    let mut first = 0;
    loop {
        table.load(first..first + viewport).await.unwrap();
        for index in first..first + viewport {
            match table.row(index) {
                Some(row) => all.push(row.cells().map(|c| c.map(str::to_string)).collect()),
                None => return all,
            }
        }
        first += viewport;
    }
}

fn text(cells: &[&str]) -> Vec<Option<String>> {
    cells.iter().map(|c| Some(c.to_string())).collect()
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn a_table_with_a_primary_key_scrolls_end_to_end_in_key_order_through_keyset_windows() {
    let (_pg, conn) = postgres_with(
        "CREATE TABLE people (id int PRIMARY KEY, name text NOT NULL);
         INSERT INTO people SELECT n, 'p' || n FROM generate_series(2345, 1, -1) AS n",
    )
    .await;

    let mut table = WindowedTable::open(conn, &TableRef::new("public", "people"))
        .await
        .unwrap()
        .with_windows(100, 3);
    assert_eq!(table.browse_mode(), BrowseMode::Keyset);
    let names: Vec<_> = table
        .info()
        .columns
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["id", "name"]);

    let rows = scroll_all(&mut table, 37).await;

    assert_eq!(rows.len(), 2345);
    assert_eq!(rows[0], text(&["1", "p1"]));
    assert_eq!(rows[1233], text(&["1234", "p1234"]));
    assert_eq!(rows[2344], text(&["2345", "p2345"]));
    assert_eq!(table.known_len(), Some(2345));
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn sorting_by_a_column_with_duplicates_and_nulls_misses_and_repeats_no_row_across_windows() {
    // Composite primary key; `amount` repeats a handful of values and is
    // NULL for every fifth row; text keys need quoting and escaping.
    let (_pg, conn) = postgres_with(
        "CREATE TABLE orders (region text, n int, amount int, PRIMARY KEY (region, n));
         INSERT INTO orders
           SELECT r, n, CASE WHEN n % 5 = 0 THEN NULL ELSE n % 7 END
           FROM unnest(ARRAY['north', 'o''brien', 'back' || chr(92) || 'slash']) AS r,
                generate_series(1, 150) AS n",
    )
    .await;
    let mut table = WindowedTable::open(conn.clone(), &TableRef::new("public", "orders"))
        .await
        .unwrap()
        .with_windows(7, 2);

    for (column, direction, order_by) in [
        (
            2,
            SortDirection::Ascending,
            "amount ASC NULLS LAST, region, n",
        ),
        (
            2,
            SortDirection::Descending,
            "amount DESC NULLS LAST, region DESC, n DESC",
        ),
        (0, SortDirection::Descending, "region DESC, n DESC"),
    ] {
        table.set_sort(Some(Sort { column, direction }));
        let rows = scroll_all(&mut table, 5).await;

        // PostgreSQL ordering the whole table in one go is the reference.
        let expected = conn
            .run(&format!("SELECT * FROM orders ORDER BY {order_by}"), 1_000)
            .await
            .unwrap()
            .rows
            .to_vec();
        assert_eq!(expected.len(), 450);
        assert_eq!(rows, expected, "sorted by {order_by}");
    }
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn a_table_or_view_without_a_primary_key_falls_back_to_offset_windows_and_is_flagged() {
    let (_pg, conn) = postgres_with(
        "CREATE TABLE events (kind text, at int);
         INSERT INTO events SELECT 'k' || (n % 3), n FROM generate_series(1, 300) AS n;
         CREATE VIEW recent AS SELECT * FROM events WHERE at > 100",
    )
    .await;

    for (name, expected) in [("events", 300), ("recent", 200)] {
        let mut table = WindowedTable::open(conn.clone(), &TableRef::new("public", name))
            .await
            .unwrap()
            .with_windows(16, 2);
        assert_eq!(table.browse_mode(), BrowseMode::Offset, "{name}");

        let mut ats: Vec<i32> = scroll_all(&mut table, 9)
            .await
            .iter()
            .map(|row| row[1].as_deref().unwrap().parse().unwrap())
            .collect();
        ats.sort_unstable();
        let all: Vec<i32> = (301 - expected..=300).collect();
        assert_eq!(ats, all, "{name}: every row exactly once");
    }
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn opening_reports_a_row_estimate_from_statistics_and_counts_exactly_only_on_request() {
    let (_pg, conn) = postgres_with(
        "CREATE TABLE analyzed (id int PRIMARY KEY);
         INSERT INTO analyzed SELECT generate_series(1, 20000);
         ANALYZE analyzed;
         CREATE TABLE fresh (id int PRIMARY KEY);
         INSERT INTO fresh SELECT generate_series(1, 20000)",
    )
    .await;

    let mut analyzed = WindowedTable::open(conn.clone(), &TableRef::new("public", "analyzed"))
        .await
        .unwrap();
    assert_eq!(analyzed.row_estimate(), Some(20_000));
    assert_eq!(analyzed.known_len(), None, "opening never counts");
    assert_eq!(analyzed.exact_count().await.unwrap(), 20_000);
    assert_eq!(analyzed.known_len(), Some(20_000));

    // Never analyzed: the planner still estimates from the table's size.
    let fresh = WindowedTable::open(conn, &TableRef::new("public", "fresh"))
        .await
        .unwrap();
    let estimate = fresh.row_estimate().expect("an estimate");
    assert!((10_000..=40_000).contains(&estimate), "estimate {estimate}");
}

#[tokio::test]
#[ignore = "needs Docker (testcontainers)"]
async fn opening_a_table_that_does_not_exist_says_so() {
    let (_pg, conn) = postgres_with("").await;

    let err = WindowedTable::open(conn, &TableRef::new("public", "nope"))
        .await
        .err()
        .unwrap();

    assert!(
        matches!(&err, QueryError::Database { code, .. } if code == "42P01"),
        "{err:?}"
    );
}
