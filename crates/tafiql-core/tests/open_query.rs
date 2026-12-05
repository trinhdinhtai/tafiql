//! Opening an editor statement: windowed when its ORDER BY is a unique
//! key, capped otherwise (M1 spec, "Editor query results").

use std::sync::Arc;

use tafiql_core::{
    open_query, Connection, DbFuture, Opened, QueryResult, Rows, RunFuture, SimulatedSource, Sort,
    SortDirection, TableInfo, TableRef, WindowQuery,
};

/// The simulated table, plus `run` answering with a one-column marker
/// result, so a capped outcome is recognizable.
struct Source(SimulatedSource);

impl Connection for Source {
    fn run<'a>(&'a self, _sql: &'a str, _row_cap: usize) -> RunFuture<'a> {
        Box::pin(async {
            let mut rows = Rows::with_width(1);
            rows.push_row([Some("ran")]);
            Ok(QueryResult {
                columns: vec!["marker".into()],
                column_types: vec!["text".into()],
                rows,
                ..QueryResult::default()
            })
        })
    }
    fn describe_table<'a>(&'a self, table: &'a TableRef) -> DbFuture<'a, TableInfo> {
        self.0.describe_table(table)
    }
    fn fetch_window<'a>(
        &'a self,
        table: &'a TableInfo,
        query: &'a WindowQuery,
    ) -> DbFuture<'a, Rows> {
        self.0.fetch_window(table, query)
    }
    fn count_rows<'a>(&'a self, table: &'a TableRef) -> DbFuture<'a, u64> {
        self.0.count_rows(table)
    }
}

async fn open(sql: &str) -> Opened {
    let conn: Arc<dyn Connection> = Arc::new(Source(SimulatedSource::with_row_count(1_000)));
    open_query(conn, sql, 100).await.unwrap()
}

/// The first id served, if the statement was windowed.
async fn windowed_first_id(sql: &str) -> Option<(Option<Sort>, String)> {
    match open(sql).await {
        Opened::Windowed(mut table) => {
            table.load(0..1).await.unwrap();
            let id = table.row(0).unwrap().get(0).unwrap().to_string();
            Some((table.sort(), id))
        }
        Opened::Rows(_) => None,
    }
}

#[tokio::test]
async fn ordering_a_whole_table_by_its_primary_key_is_windowed() {
    for sql in [
        "SELECT * FROM public.simulated ORDER BY id",
        "select * from simulated order by id asc;",
        "SELECT * FROM \"public\".\"simulated\" ORDER BY \"id\"",
        "-- browse\nSELECT *\n  FROM simulated\n ORDER BY id /* key */",
    ] {
        assert_eq!(
            windowed_first_id(sql).await,
            Some((None, "1".into())),
            "{sql}"
        );
    }
}

#[tokio::test]
async fn a_descending_key_is_windowed_from_the_other_end() {
    let (sort, id) = windowed_first_id("SELECT * FROM simulated ORDER BY id DESC")
        .await
        .unwrap();
    assert_eq!(
        sort,
        Some(Sort {
            column: 0,
            direction: SortDirection::Descending
        })
    );
    assert_eq!(id, "1000");
}

#[tokio::test]
async fn a_column_then_the_primary_key_is_windowed_as_that_sort() {
    let (sort, id) = windowed_first_id("SELECT * FROM simulated ORDER BY name, id")
        .await
        .unwrap();
    assert_eq!(
        sort,
        Some(Sort {
            column: 1,
            direction: SortDirection::Ascending
        })
    );
    assert_eq!(id, "1");
}

#[tokio::test]
async fn anything_without_a_deterministic_order_over_a_unique_key_runs_capped() {
    for sql in [
        "SELECT * FROM simulated",
        "SELECT * FROM simulated ORDER BY name",
        "SELECT * FROM simulated ORDER BY id, name",
        "SELECT * FROM simulated ORDER BY name DESC, id DESC",
        "SELECT * FROM simulated WHERE id > 5 ORDER BY id",
        "SELECT * FROM simulated ORDER BY id LIMIT 10",
        "SELECT id FROM simulated ORDER BY id",
        "SELECT * FROM missing ORDER BY id",
        "UPDATE simulated SET name = 'x'",
    ] {
        assert!(
            matches!(open(sql).await, Opened::Rows(r) if r.columns == ["marker"]),
            "{sql}"
        );
    }
}

#[tokio::test]
async fn a_nullable_column_descending_is_windowed_only_with_nulls_last() {
    // The engine puts NULLs last; plain DESC puts them first.
    assert!(
        windowed_first_id("SELECT * FROM simulated ORDER BY name DESC NULLS LAST, id DESC")
            .await
            .is_some()
    );
}
