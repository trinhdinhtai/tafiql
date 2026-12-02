//! Result rows stored compactly.
//!
//! Every cell is text (`None` is SQL NULL). Instead of one `String` per
//! cell — thousands of allocations for a modest result — all text lives in
//! one buffer and each cell is a span into it. Building a result costs a
//! handful of allocations however many cells it has.

use std::fmt;

/// The rows of a query result, row-major, every cell as text.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Rows {
    text: String,
    /// One span into `text` per cell, row by row; `None` is SQL NULL.
    cells: Vec<Option<(u32, u32)>>,
    width: usize,
    count: usize,
}

impl Rows {
    /// Empty rows of `width` cells each.
    pub(crate) fn with_width(width: usize) -> Self {
        Self {
            width,
            ..Self::default()
        }
    }

    /// Append one row; `cells` must yield exactly `width` values.
    pub(crate) fn push_row<'a>(&mut self, cells: impl IntoIterator<Item = Option<&'a str>>) {
        for cell in cells {
            self.cells.push(cell.map(|text| {
                let start = self.text.len() as u32;
                self.text.push_str(text);
                (start, self.text.len() as u32)
            }));
        }
        self.count += 1;
    }

    /// How many rows there are.
    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Cells per row.
    pub fn width(&self) -> usize {
        self.width
    }

    /// The cell at `row`, `col`: `None` for SQL NULL or out of range.
    pub fn get(&self, row: usize, col: usize) -> Option<&str> {
        if row >= self.count || col >= self.width {
            return None;
        }
        self.cells[row * self.width + col]
            .map(|(start, end)| &self.text[start as usize..end as usize])
    }

    /// The cells of one row, left to right.
    pub fn row(&self, row: usize) -> impl Iterator<Item = Option<&str>> + '_ {
        (0..self.width).map(move |col| self.get(row, col))
    }

    /// Every row as owned strings — one allocation per cell, so meant for
    /// tests and small results.
    pub fn to_vec(&self) -> Vec<Vec<Option<String>>> {
        (0..self.count)
            .map(|row| self.row(row).map(|cell| cell.map(str::to_string)).collect())
            .collect()
    }
}

impl fmt::Debug for Rows {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.to_vec()).finish()
    }
}
