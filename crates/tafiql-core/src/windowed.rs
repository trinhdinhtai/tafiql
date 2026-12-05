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
    info: Arc<TableInfo>,
    /// Bumped whenever loaded rows are dropped, so a window fetched before
    /// then is recognized as stale when it arrives.
    generation: u64,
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
    /// Rows known to exist: the end of the furthest window fetched.
    seen: u64,
}

impl WindowedTable {
    /// Open `table`: describe it, fetch no rows.
    pub async fn open(conn: Arc<dyn Connection>, table: &TableRef) -> Result<Self, QueryError> {
        let info = conn.describe_table(table).await?;
        Ok(Self::from_info(conn, info))
    }

    /// A table already described by `conn`.
    pub(crate) fn from_info(conn: Arc<dyn Connection>, info: TableInfo) -> Self {
        Self {
            key_columns: info.key_columns(None),
            anchors: BTreeMap::new(),
            conn,
            info: Arc::new(info),
            generation: 0,
            sort: None,
            window_rows: DEFAULT_WINDOW_ROWS,
            cached_windows: DEFAULT_CACHED_WINDOWS,
            windows: VecDeque::new(),
            len: None,
            seen: 0,
        }
    }

    /// Use windows of `window_rows` rows and keep at most `cached_windows`
    /// of them: memory is bounded by their product. Drops what is loaded.
    /// Zero counts as one: a window always holds a row and the cache a window.
    pub fn with_windows(mut self, window_rows: usize, cached_windows: usize) -> Self {
        self.window_rows = window_rows.max(1);
        self.cached_windows = cached_windows.max(1);
        self.drop_rows();
        self
    }

    /// Forget every loaded window; fetches already under way go stale.
    fn drop_rows(&mut self) {
        self.windows.clear();
        self.anchors.clear();
        self.generation += 1;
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

    /// How many rows a view should let the user scroll through: the exact
    /// length once known, else the Row Estimate, stretched a window past
    /// the furthest rows seen so a low estimate never walls off the rest.
    pub fn scroll_len(&self) -> u64 {
        self.len.unwrap_or_else(|| {
            let beyond_seen = self.seen + self.window_rows as u64;
            self.row_estimate().unwrap_or(0).max(beyond_seen)
        })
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
        self.drop_rows();
    }

    /// Make sure the rows in `rows` are loaded, fetching the windows that
    /// cover them. A range wider than the cache loads only as many windows
    /// from its start as the cache holds.
    pub async fn load(&mut self, rows: Range<u64>) -> Result<(), QueryError> {
        while let Some(request) = self.next_request(rows.clone()) {
            let fetched = request.fetch().await?;
            self.insert(fetched);
        }
        Ok(())
    }

    /// The first window still missing for the rows in `rows`, as a request
    /// that runs on its own: fetch it anywhere, then hand the result to
    /// [`insert`](Self::insert). `None` once they are all loaded. Loaded
    /// windows in the range count as just used.
    pub fn next_request(&mut self, rows: Range<u64>) -> Option<WindowRequest> {
        if rows.is_empty() {
            return None;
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
            return Some(WindowRequest {
                conn: self.conn.clone(),
                info: self.info.clone(),
                query: self.query_for(window),
                window,
                generation: self.generation,
            });
        }
        None
    }

    /// Take in a window fetched from a [`WindowRequest`]. A window fetched
    /// before the loaded rows were last dropped (a new sort) is ignored.
    pub fn insert(&mut self, fetched: FetchedWindow) {
        let FetchedWindow {
            window,
            generation,
            rows: fetched,
        } = fetched;
        if generation != self.generation {
            return;
        }
        let size = self.window_rows as u64;
        // The window asked for one row more than it holds: without that
        // row, the table ends here. An empty window past the top only
        // says the end is somewhere before it, not where.
        let ends_here = fetched.len() <= self.window_rows;
        if ends_here && (!fetched.is_empty() || window == 0) {
            self.len = Some(window * size + fetched.len() as u64);
        }
        let held = fetched.len().min(self.window_rows);
        self.seen = self.seen.max(window * size + held as u64);
        if self.browse_mode() == BrowseMode::Keyset && held > 0 {
            let last = held - 1;
            let key = self
                .key_columns
                .iter()
                .map(|&col| fetched.get(last, col).map(str::to_string));
            self.anchors.insert(window, key.collect());
        }
        // The same window fetched twice replaces itself.
        self.windows.retain(|(k, _)| *k != window);
        if self.windows.len() == self.cached_windows {
            self.windows.pop_front();
        }
        self.windows.push_back((window, fetched));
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

/// One window to fetch, from [`WindowedTable::next_request`]. It owns what
/// the fetch needs, so it can run on another task while the table keeps
/// serving the rows it has.
pub struct WindowRequest {
    conn: Arc<dyn Connection>,
    info: Arc<TableInfo>,
    query: WindowQuery,
    window: u64,
    generation: u64,
}

impl WindowRequest {
    pub async fn fetch(self) -> Result<FetchedWindow, QueryError> {
        let rows = self.conn.fetch_window(&self.info, &self.query).await?;
        Ok(FetchedWindow {
            window: self.window,
            generation: self.generation,
            rows,
        })
    }
}

/// A fetched window, for [`WindowedTable::insert`].
pub struct FetchedWindow {
    window: u64,
    generation: u64,
    rows: Rows,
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
