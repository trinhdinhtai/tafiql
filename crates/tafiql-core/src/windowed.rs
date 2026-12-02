//! The Windowed Fetch engine (ADR 0001).
//!
//! A [`WindowedTable`] never holds a Large Table whole: rows are fetched in
//! fixed-size windows through the [`Connection`] trait as the view asks for
//! them.

use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::sync::Arc;

use crate::connection::{Connection, QueryError};
use crate::rows::Rows;
use crate::table::{BrowseMode, Key, Sort, TableInfo, TableRef, WindowQuery};

/// Rows per window.
pub const DEFAULT_WINDOW_ROWS: usize = 500;

/// Windows kept in memory; the least recently used is evicted first.
pub const DEFAULT_CACHED_WINDOWS: usize = 16;

/// A table opened for Windowed Fetch.
pub struct WindowedTable {
    conn: Arc<dyn Connection>,
    info: TableInfo,
    sort: Option<Sort>,
    window_rows: usize,
    cached_windows: usize,
    /// Loaded windows by index, least recently used first.
    windows: VecDeque<(u64, Rows)>,
    /// Keyset mode: the key of the last row of every window fetched so
    /// far, by window index. One key per window, never evicted: a few MB
    /// even after visiting every window of a 10M-row table.
    anchors: BTreeMap<u64, Key>,
    /// Columns of a row that make up its key under the current sort.
    key_columns: Vec<usize>,
    /// The exact row count, once a window has reached the end.
    len: Option<u64>,
}

impl WindowedTable {
    /// Open `table`: describe it, fetch no rows.
    pub async fn open(conn: Arc<dyn Connection>, table: &TableRef) -> Result<Self, QueryError> {
        let info = conn.describe_table(table).await?;
        Ok(Self {
            key_columns: info.key_columns(None),
            anchors: BTreeMap::new(),
            conn,
            info,
            sort: None,
            window_rows: DEFAULT_WINDOW_ROWS,
            cached_windows: DEFAULT_CACHED_WINDOWS,
            windows: VecDeque::new(),
            len: None,
        })
    }

    /// Use windows of `window_rows` rows and keep at most `cached_windows`
    /// of them: memory is bounded by their product. Drops what is loaded.
    /// Zero counts as one: a window always holds a row and the cache a window.
    pub fn with_windows(mut self, window_rows: usize, cached_windows: usize) -> Self {
        self.window_rows = window_rows.max(1);
        self.cached_windows = cached_windows.max(1);
        self.windows.clear();
        self.anchors.clear();
        self
    }

    /// Rows held in memory right now.
    pub fn cached_rows(&self) -> usize {
        let held = |rows: &Rows| rows.len().min(self.window_rows);
        self.windows.iter().map(|(_, rows)| held(rows)).sum()
    }

    pub fn info(&self) -> &TableInfo {
        &self.info
    }

    pub fn browse_mode(&self) -> BrowseMode {
        self.info.browse_mode()
    }

    pub fn row_estimate(&self) -> Option<u64> {
        self.info.row_estimate
    }

    /// The exact row count, once known: when a window reached the end of
    /// the table or [`exact_count`](Self::exact_count) ran.
    pub fn known_len(&self) -> Option<u64> {
        self.len
    }

    /// Count the rows exactly. Can be slow on a Large Table, so it runs
    /// only when asked.
    pub async fn exact_count(&mut self) -> Result<u64, QueryError> {
        let count = self.conn.count_rows(&self.info.table).await?;
        self.len = Some(count);
        Ok(count)
    }

    pub fn sort(&self) -> Option<Sort> {
        self.sort
    }

    /// Order rows by `sort` (`None`: the primary key, or no order without
    /// one). Keyset windows then key on `(sort column, primary key)`.
    /// Loaded rows are dropped; the length stays known.
    pub fn set_sort(&mut self, sort: Option<Sort>) {
        self.sort = sort;
        self.key_columns = self.info.key_columns(sort);
        self.windows.clear();
        self.anchors.clear();
    }

    /// Make sure the rows in `rows` are loaded, fetching the windows that
    /// cover them. A range wider than the cache loads only as many windows
    /// from its start as the cache holds.
    pub async fn load(&mut self, rows: Range<u64>) -> Result<(), QueryError> {
        if rows.is_empty() {
            return Ok(());
        }
        let size = self.window_rows as u64;
        let first = rows.start / size;
        let last = ((rows.end - 1) / size).min(first + self.cached_windows as u64 - 1);
        for window in first..=last {
            if self.len.is_some_and(|len| window * size >= len) {
                break;
            }
            let cached = self.windows.iter().position(|(k, _)| *k == window);
            if let Some(hit) = cached.and_then(|at| self.windows.remove(at)) {
                // Now the most recently used.
                self.windows.push_back(hit);
                continue;
            }
            let query = self.query_for(window);
            let fetched = self.conn.fetch_window(&self.info, &query).await?;
            // The window asked for one row more than it holds: without that
            // row, the table ends here. An empty window past the top only
            // says the end is somewhere before it, not where.
            let ends_here = fetched.len() <= self.window_rows;
            if ends_here && (!fetched.is_empty() || window == 0) {
                self.len = Some(window * size + fetched.len() as u64);
            }
            let held = fetched.len().min(self.window_rows);
            if self.browse_mode() == BrowseMode::Keyset && held > 0 {
                let last = held - 1;
                let key = self
                    .key_columns
                    .iter()
                    .map(|&col| fetched.get(last, col).map(str::to_string));
                self.anchors.insert(window, key.collect());
            }
            if self.windows.len() == self.cached_windows {
                self.windows.pop_front();
            }
            self.windows.push_back((window, fetched));
        }
        Ok(())
    }

    /// The request for window `window`. Keyset mode continues from the
    /// nearest window before it whose last key is known and skips the
    /// windows in between, so scrolling on costs one keyset seek and a jump
    /// costs a skip only once.
    fn query_for(&self, window: u64) -> WindowQuery {
        let size = self.window_rows as u64;
        let (after, skip) = match self.browse_mode() {
            BrowseMode::Offset => (None, window * size),
            BrowseMode::Keyset => match self.anchors.range(..window).next_back() {
                Some((&before, key)) => (Some(key.clone()), (window - before - 1) * size),
                None => (None, window * size),
            },
        };
        WindowQuery {
            sort: self.sort,
            after,
            skip,
            // One extra row tells whether the table goes on past the window.
            limit: self.window_rows + 1,
        }
    }

    /// Row `index`, if it is loaded.
    pub fn row(&self, index: u64) -> Option<RowView<'_>> {
        let size = self.window_rows as u64;
        let (_, rows) = self.windows.iter().find(|(k, _)| *k == index / size)?;
        let row = (index % size) as usize;
        (row < rows.len()).then_some(RowView { rows, row })
    }
}

/// One loaded row.
#[derive(Clone, Copy)]
pub struct RowView<'a> {
    rows: &'a Rows,
    row: usize,
}

impl<'a> RowView<'a> {
    /// The cell in column `col`: `None` for SQL NULL.
    pub fn get(&self, col: usize) -> Option<&'a str> {
        self.rows.get(self.row, col)
    }

    /// The cells left to right.
    pub fn cells(&self) -> impl Iterator<Item = Option<&'a str>> + 'a {
        let (rows, row) = (self.rows, self.row);
        (0..rows.width()).map(move |col| rows.get(row, col))
    }
}
