//! The Windowed Fetch engine against the simulated 10M-row source, through
//! the `Connection` trait (ADR 0001, ADR 0003).

use std::sync::{Arc, Mutex};

use tafiql_core::{
    BrowseMode, Connection, DbFuture, Rows, RunFuture, SimulatedSource, Sort, SortDirection,
    TableInfo, TableRef, WindowQuery, WindowedTable,
};

fn simulated(row_count: u64) -> Arc<dyn Connection> {
    Arc::new(SimulatedSource::with_row_count(row_count))
}

/// The row's cells as owned text, `None` when the row is not loaded.
fn row(table: &WindowedTable, index: u64) -> Option<Vec<String>> {
    table.row(index).map(|row| {
        row.cells()
            .map(|c| c.unwrap_or("NULL").to_string())
            .collect()
    })
}

#[tokio::test]
async fn opening_a_large_table_reports_keyset_browsing_and_a_row_estimate_and_serves_the_first_rows(
) {
    let mut table = WindowedTable::open(simulated(10_000_000), &SimulatedSource::table())
        .await
        .unwrap();

    assert_eq!(table.browse_mode(), BrowseMode::Keyset);
    assert_eq!(table.row_estimate(), Some(10_000_000));

    table.load(0..3).await.unwrap();
    assert_eq!(row(&table, 0).unwrap(), ["1", "user_00000001", "0.01"]);
    assert_eq!(row(&table, 2).unwrap(), ["3", "user_00000003", "0.03"]);
}

#[tokio::test]
async fn scrolling_through_a_table_serves_every_row_in_order_while_holding_a_bounded_number_of_rows(
) {
    let mut table = WindowedTable::open(simulated(1_000), &SimulatedSource::table())
        .await
        .unwrap()
        .with_windows(10, 3);

    // A 7-row viewport moving 4 rows at a time crosses every window edge.
    let mut first = 0;
    while first < 1_000 {
        table.load(first..first + 7).await.unwrap();
        for index in first..(first + 7).min(1_000) {
            assert_eq!(row(&table, index).unwrap()[0], (index + 1).to_string());
        }
        assert!(table.cached_rows() <= 30, "cached {}", table.cached_rows());
        first += 4;
    }

    // The top was evicted long ago.
    assert!(table.row(0).is_none());
}

#[tokio::test]
async fn jumping_to_the_end_of_a_large_table_serves_the_last_rows_and_learns_its_exact_length() {
    let mut table = WindowedTable::open(simulated(10_000_000), &SimulatedSource::table())
        .await
        .unwrap();
    assert_eq!(
        table.known_len(),
        None,
        "the length is unknown until the end is seen"
    );

    table.load(9_999_990..10_000_010).await.unwrap();

    assert_eq!(row(&table, 9_999_999).unwrap()[1], "user_10000000");
    assert!(table.row(10_000_000).is_none());
    assert_eq!(table.known_len(), Some(10_000_000));

    // Back to the middle: right rows again.
    table.load(5_000_000..5_000_001).await.unwrap();
    assert_eq!(row(&table, 5_000_000).unwrap()[0], "5000001");
}

#[tokio::test]
async fn sorting_descending_serves_rows_from_the_end_and_keeps_scrolling_in_that_order() {
    let mut table = WindowedTable::open(simulated(1_000), &SimulatedSource::table())
        .await
        .unwrap()
        .with_windows(10, 4);
    table.load(0..10).await.unwrap();

    table.set_sort(Some(Sort {
        column: 1,
        direction: SortDirection::Descending,
    }));
    assert!(table.row(0).is_none(), "rows in the old order are dropped");

    for start in (0..60).step_by(6) {
        table.load(start..start + 6).await.unwrap();
    }
    let names: Vec<_> = (0..60)
        .map(|i| row(&table, i).map(|r| r[1].clone()))
        .collect();
    // Only the last 4 windows are still cached; those must read 960 down to 941.
    assert_eq!(names[20].as_deref(), Some("user_00000980"));
    assert_eq!(names[59].as_deref(), Some("user_00000941"));
    for (i, name) in names.iter().enumerate().skip(20) {
        assert_eq!(
            name.as_deref(),
            Some(format!("user_{:08}", 1_000 - i).as_str())
        );
    }
}

#[tokio::test]
async fn a_table_that_ends_exactly_on_a_window_edge_reveals_its_length_with_its_last_window() {
    let mut table = WindowedTable::open(simulated(100), &SimulatedSource::table())
        .await
        .unwrap()
        .with_windows(10, 2);

    table.load(90..100).await.unwrap();

    assert_eq!(table.known_len(), Some(100));
    assert_eq!(row(&table, 99).unwrap()[0], "100");
    assert!(table.row(100).is_none());
}

#[tokio::test]
async fn a_jump_past_the_end_learns_no_false_length_and_the_rows_before_it_still_load() {
    let mut table = WindowedTable::open(simulated(1_000), &SimulatedSource::table())
        .await
        .unwrap()
        .with_windows(100, 4);

    table.load(2_500..2_550).await.unwrap();
    assert!(table.row(2_500).is_none());
    assert_ne!(table.known_len(), Some(2_500));

    table.load(950..1_050).await.unwrap();
    assert_eq!(row(&table, 999).unwrap()[0], "1000");
    assert_eq!(table.known_len(), Some(1_000));
}

#[tokio::test]
async fn the_exact_count_runs_only_on_request_and_then_is_the_known_length() {
    let mut table = WindowedTable::open(simulated(1_234), &SimulatedSource::table())
        .await
        .unwrap();
    assert_eq!(table.known_len(), None);

    assert_eq!(table.exact_count().await.unwrap(), 1_234);
    assert_eq!(table.known_len(), Some(1_234));
}

/// A connection that records every window request before serving it.
struct Recording {
    inner: SimulatedSource,
    queries: Mutex<Vec<WindowQuery>>,
}

impl Connection for Recording {
    fn run<'a>(&'a self, sql: &'a str, row_cap: usize) -> RunFuture<'a> {
        self.inner.run(sql, row_cap)
    }
    fn describe_table<'a>(&'a self, table: &'a TableRef) -> DbFuture<'a, TableInfo> {
        self.inner.describe_table(table)
    }
    fn fetch_window<'a>(
        &'a self,
        table: &'a TableInfo,
        query: &'a WindowQuery,
    ) -> DbFuture<'a, Rows> {
        self.queries.lock().unwrap().push(query.clone());
        self.inner.fetch_window(table, query)
    }
    fn count_rows<'a>(&'a self, table: &'a TableRef) -> DbFuture<'a, u64> {
        self.inner.count_rows(table)
    }
}

#[tokio::test]
async fn scrolling_on_continues_from_the_last_key_seen_instead_of_skipping_from_the_top() {
    let conn = Arc::new(Recording {
        inner: SimulatedSource::with_row_count(10_000_000),
        queries: Mutex::new(Vec::new()),
    });
    let mut table = WindowedTable::open(conn.clone(), &SimulatedSource::table())
        .await
        .unwrap()
        .with_windows(100, 4);

    // A jump deep into the table, then scrolling on past its window.
    table.load(5_000_000..5_000_050).await.unwrap();
    table.load(5_000_050..5_000_150).await.unwrap();
    table.load(5_000_150..5_000_250).await.unwrap();
    assert_eq!(row(&table, 5_000_249).unwrap()[0], "5000250");

    let queries = conn.queries.lock().unwrap();
    let continued: Vec<_> = queries[1..]
        .iter()
        .map(|q| (q.after.clone(), q.skip))
        .collect();
    assert_eq!(
        continued,
        [
            (Some(vec![Some("5000100".to_string())]), 0),
            (Some(vec![Some("5000200".to_string())]), 0),
        ]
    );
}

#[tokio::test]
async fn a_window_can_be_fetched_while_the_table_stays_readable() {
    let mut table = WindowedTable::open(simulated(1_000), &SimulatedSource::table())
        .await
        .unwrap()
        .with_windows(10, 3);

    let request = table
        .next_request(25..27)
        .expect("rows 25..27 are not loaded");
    // The fetch owns everything it needs: the table is free meanwhile.
    let fetched = request.fetch().await.unwrap();
    assert!(table.row(25).is_none());
    table.insert(fetched);

    assert_eq!(row(&table, 25).unwrap()[0], "26");
    assert_eq!(row(&table, 26).unwrap()[0], "27");
    assert!(table.next_request(25..27).is_none(), "already loaded");
}

#[tokio::test]
async fn a_window_fetched_before_the_sort_changed_is_dropped() {
    let mut table = WindowedTable::open(simulated(1_000), &SimulatedSource::table())
        .await
        .unwrap()
        .with_windows(10, 3);

    let stale = table.next_request(0..5).unwrap().fetch().await.unwrap();
    table.set_sort(Some(Sort {
        column: 0,
        direction: SortDirection::Descending,
    }));
    table.insert(stale);

    assert!(
        table.row(0).is_none(),
        "ascending rows must not show under a descending sort"
    );
}

/// The simulated table, but its Row Estimate is wrong.
struct MisEstimated {
    inner: SimulatedSource,
    estimate: Option<u64>,
}

impl Connection for MisEstimated {
    fn run<'a>(&'a self, sql: &'a str, row_cap: usize) -> RunFuture<'a> {
        self.inner.run(sql, row_cap)
    }
    fn describe_table<'a>(&'a self, table: &'a TableRef) -> DbFuture<'a, TableInfo> {
        Box::pin(async move {
            let mut info = self.inner.describe_table(table).await?;
            info.row_estimate = self.estimate;
            Ok(info)
        })
    }
    fn fetch_window<'a>(
        &'a self,
        table: &'a TableInfo,
        query: &'a WindowQuery,
    ) -> DbFuture<'a, Rows> {
        self.inner.fetch_window(table, query)
    }
    fn count_rows<'a>(&'a self, table: &'a TableRef) -> DbFuture<'a, u64> {
        self.inner.count_rows(table)
    }
}

async fn mis_estimated(rows: u64, estimate: Option<u64>) -> WindowedTable {
    let conn = Arc::new(MisEstimated {
        inner: SimulatedSource::with_row_count(rows),
        estimate,
    });
    WindowedTable::open(conn, &SimulatedSource::table())
        .await
        .unwrap()
        .with_windows(10, 3)
}

#[tokio::test]
async fn the_scroll_length_is_the_row_estimate_until_the_end_is_seen() {
    let mut table = mis_estimated(100, Some(1_000)).await;
    assert_eq!(table.scroll_len(), 1_000);

    table.load(95..105).await.unwrap();
    assert_eq!(
        table.scroll_len(),
        100,
        "the end was reached: the exact length wins"
    );
}

#[tokio::test]
async fn the_scroll_length_grows_past_a_low_estimate_while_rows_keep_coming() {
    let mut table = mis_estimated(1_000, Some(20)).await;
    assert_eq!(table.scroll_len(), 20);

    table.load(10..20).await.unwrap();
    assert!(
        table.scroll_len() > 20,
        "the window at the estimate was full: there is more to scroll to"
    );

    let mut no_estimate = mis_estimated(1_000, None).await;
    assert!(
        no_estimate.scroll_len() > 0,
        "unknown size still scrolls to the first window"
    );
    no_estimate.load(0..1).await.unwrap();
    assert!(no_estimate.scroll_len() > 10);
}

#[tokio::test]
async fn sorting_by_score_serves_every_row_once_in_score_then_id_order_across_windows() {
    // 25,000 rows: score repeats every 10,000 ids, so ties span windows.
    for direction in [SortDirection::Ascending, SortDirection::Descending] {
        let mut table = WindowedTable::open(simulated(25_000), &SimulatedSource::table())
            .await
            .unwrap()
            .with_windows(700, 4);
        table.set_sort(Some(Sort {
            column: 2,
            direction,
        }));

        let mut seen = Vec::with_capacity(25_000);
        for first in (0..25_000).step_by(700) {
            table.load(first..first + 700).await.unwrap();
            for index in first..(first + 700).min(25_000) {
                let row = row(&table, index).unwrap();
                let id: u64 = row[0].parse().unwrap();
                seen.push(((id % 10_000) as f64 / 100.0, id, row[2].clone()));
            }
        }
        assert!(table.row(25_000).is_none());

        let mut expected = seen.clone();
        expected.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        if direction == SortDirection::Descending {
            expected.reverse();
        }
        assert_eq!(seen, expected, "{direction:?}");
        let mut ids: Vec<u64> = seen.iter().map(|s| s.1).collect();
        ids.sort_unstable();
        assert_eq!(ids, (1..=25_000).collect::<Vec<_>>(), "every row once");
        // The cell is the score the id gives.
        assert!(seen
            .iter()
            .all(|(score, _, text)| text.parse::<f64>().unwrap() == *score));
    }
}

#[tokio::test]
async fn a_jump_deep_into_a_score_sort_serves_the_right_rows() {
    let mut table = WindowedTable::open(simulated(10_000_000), &SimulatedSource::table())
        .await
        .unwrap();
    table.set_sort(Some(Sort {
        column: 2,
        direction: SortDirection::Ascending,
    }));
    // Score 0.00 holds ids 10000, 20000, …, 10,000,000: 1,000 rows. Then
    // score 0.01 starts with id 1.
    table.load(999..1_001).await.unwrap();
    assert_eq!(row(&table, 999).unwrap()[0], "10000000");
    assert_eq!(row(&table, 1_000).unwrap()[0], "1");
    table.load(9_999_999..10_000_000).await.unwrap();
    assert_eq!(row(&table, 9_999_999).unwrap()[0], "9999999");
}
