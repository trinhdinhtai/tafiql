//! The simulated 10M-row source.
//!
//! A deterministic, in-process stand-in for a Large Table (see GLOSSARY):
//! it can serve keyset windows (ADR 0001) at any depth without ever
//! materializing its rows — row content is derived from the id. The
//! Windowed Fetch engine, the criterion benchmarks and the CI memory gate
//! all run against this fixture (ADR 0004).

use crate::connection::{
    undefined_table, unsupported, Connection, DbFuture, QueryError, RunFuture,
};
use crate::rows::Rows;
use crate::table::{ColumnInfo, Sort, SortDirection, TableInfo, TableRef, WindowQuery};

/// The keyset cursor for a window: the id of the last row already seen.
///
/// Windows return rows with an id strictly greater than the key, in
/// ascending id order — the same `(pk)` keyset discipline the Windowed
/// Fetch engine applies to tables with a primary key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RowKey(pub u64);

/// One row of the simulated table.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: u64,
    pub name: String,
    pub score: f64,
}

/// A simulated Large Table with a configurable row count.
///
/// Holding a [`SimulatedSource`] costs nothing proportional to the row
/// count; rows are computed on demand.
#[derive(Debug, Clone)]
pub struct SimulatedSource {
    row_count: u64,
}

impl SimulatedSource {
    /// The fixture used by benches and tests: 10,000,000 rows.
    pub fn ten_million_rows() -> Self {
        Self::with_row_count(10_000_000)
    }

    /// A simulated table with `row_count` rows, ids `1..=row_count`.
    pub fn with_row_count(row_count: u64) -> Self {
        Self { row_count }
    }

    /// Total rows the table pretends to hold. This is the stand-in for a
    /// Row Estimate: callers never count rows to learn the size.
    pub fn row_count(&self) -> u64 {
        self.row_count
    }

    /// Serve the keyset window after `after` (`None` = from the top), at
    /// most `limit` rows, in ascending id order.
    ///
    /// Cost is proportional to the window, never to the table: a window at
    /// 10M-row depth is as cheap as the first window.
    pub fn window(&self, after: Option<RowKey>, limit: usize) -> Vec<Row> {
        let start = match after {
            Some(RowKey(key)) => key.saturating_add(1),
            None => 1,
        };
        if start > self.row_count {
            return Vec::new();
        }
        let remaining = self.row_count - start + 1;
        let count = (limit as u64).min(remaining) as usize;
        (start..start + count as u64).map(Self::row).collect()
    }

    /// Deterministic row content for an id. The same id always yields the
    /// same row, on every run and for every source size.
    fn row(id: u64) -> Row {
        Row {
            id,
            name: format!("user_{id:08}"),
            score: ((id % 10_000) as f64) / 100.0,
        }
    }

    /// The one table the source serves through [`Connection`]:
    /// `public.simulated (id int8 primary key, name text, score float8)`.
    pub fn table() -> TableRef {
        TableRef::new("public", "simulated")
    }

    fn check_table(table: &TableRef) -> Result<(), QueryError> {
        // Its search path holds only `public`.
        let table = &if table.is_qualified() {
            table.clone()
        } else {
            TableRef::new("public", table.name.clone())
        };
        if *table == Self::table() {
            Ok(())
        } else {
            Err(undefined_table(table))
        }
    }

    fn table_info(&self) -> TableInfo {
        let column = |name: &str, type_name: &str| ColumnInfo {
            name: name.into(),
            type_name: type_name.into(),
        };
        TableInfo {
            table: Self::table(),
            columns: vec![
                column("id", "bigint"),
                column("name", "text"),
                column("score", "double precision"),
            ],
            primary_key: vec![0],
            row_estimate: Some(self.row_count),
            has_physical_order: false,
        }
    }

    /// The ids of one window, in window order. `name` sorts exactly like
    /// `id` (it is the zero-padded id), so both are served; `score` is not.
    fn window_ids(&self, query: &WindowQuery) -> Result<Vec<u64>, QueryError> {
        let descending = match query.sort {
            None => false,
            Some(Sort {
                column: 0 | 1,
                direction,
            }) => direction == SortDirection::Descending,
            Some(_) => return Err(unsupported("sorting the simulated table by score")),
        };
        // The id is always the last key column.
        let after = match query.after.as_ref().and_then(|key| key.last()) {
            Some(Some(id)) => Some(
                id.parse::<u64>()
                    .map_err(|_| unsupported("a keyset key that is not a simulated row id"))?,
            ),
            Some(None) => return Err(unsupported("a NULL simulated row id")),
            None => None,
        };
        let limit = query.limit as u64;
        let ids = if descending {
            // Ids after `after`, counting down, then `skip` of them skipped.
            let below = after.map_or(self.row_count, |id| {
                id.saturating_sub(1).min(self.row_count)
            });
            let first = below.saturating_sub(query.skip);
            let count = limit.min(first);
            (first - count + 1..=first).rev().collect()
        } else {
            let first = after
                .map_or(1, |id| id.saturating_add(1))
                .saturating_add(query.skip);
            let last = first
                .saturating_add(limit)
                .saturating_sub(1)
                .min(self.row_count);
            (first..=last).collect()
        };
        Ok(ids)
    }
}

/// The simulated source as a database: one table, served in windows.
impl Connection for SimulatedSource {
    fn run<'a>(&'a self, _sql: &'a str, _row_cap: usize) -> RunFuture<'a> {
        Box::pin(async { Err(unsupported("running SQL on the simulated source")) })
    }

    fn describe_table<'a>(&'a self, table: &'a TableRef) -> DbFuture<'a, TableInfo> {
        Box::pin(async move {
            Self::check_table(table)?;
            Ok(self.table_info())
        })
    }

    fn fetch_window<'a>(
        &'a self,
        table: &'a TableInfo,
        query: &'a WindowQuery,
    ) -> DbFuture<'a, Rows> {
        Box::pin(async move {
            Self::check_table(&table.table)?;
            let mut rows = Rows::with_width(3);
            for id in self.window_ids(query)? {
                let row = Self::row(id);
                let (id, score) = (row.id.to_string(), row.score.to_string());
                rows.push_row([
                    Some(id.as_str()),
                    Some(row.name.as_str()),
                    Some(score.as_str()),
                ]);
            }
            Ok(rows)
        })
    }

    fn count_rows<'a>(&'a self, table: &'a TableRef) -> DbFuture<'a, u64> {
        Box::pin(async move {
            Self::check_table(table)?;
            Ok(self.row_count)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_content_is_derived_from_the_id() {
        let row = SimulatedSource::row(7);
        assert_eq!(row.name, "user_00000007");
        assert!((row.score - 0.07).abs() < 1e-12);
    }
}
