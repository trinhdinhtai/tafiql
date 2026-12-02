//! The Windowed Fetch engine against a real PostgreSQL started by
//! testcontainers (ADR 0001). Ignored by default like `postgres.rs`; CI
//! runs them on Linux with `--include-ignored`.

use std::sync::Arc;

use tafiql_core::{BrowseMode, Connection, ConnectionProfile, SslMode, TableRef, WindowedTable};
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
