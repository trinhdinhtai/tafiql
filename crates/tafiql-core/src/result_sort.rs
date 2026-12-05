//! Sorting a capped [`QueryResult`] in memory.
//!
//! A result that is not windowed holds at most the row cap, so a header
//! click sorts it here instead of asking the database again.

use std::cmp::Ordering;

use crate::connection::QueryResult;
use crate::table::{Sort, SortDirection};

/// PostgreSQL types whose text is a number and compares by value.
const NUMERIC_TYPES: &[&str] = &[
    "int2", "int4", "int8", "float4", "float8", "numeric", "oid", "money",
];

impl QueryResult {
    /// Row indices in `sort` order: numbers by value, everything else by
    /// text, NULLs last in either direction, ties in their original order.
    pub fn sorted_order(&self, sort: Sort) -> Vec<usize> {
        let numeric = self
            .column_types
            .get(sort.column)
            .is_some_and(|t| NUMERIC_TYPES.contains(&t.as_str()));
        let mut order: Vec<usize> = (0..self.rows.len()).collect();
        order.sort_by(|&a, &b| {
            match (self.rows.get(a, sort.column), self.rows.get(b, sort.column)) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => {
                    let ordering = if numeric {
                        compare_numbers(a, b)
                    } else {
                        a.cmp(b)
                    };
                    match sort.direction {
                        SortDirection::Ascending => ordering,
                        SortDirection::Descending => ordering.reverse(),
                    }
                }
            }
        });
        order
    }
}

/// By value when both parse; text that doesn't (`NaN`, `$1.00`) falls back
/// to comparing as text.
fn compare_numbers(a: &str, b: &str) -> Ordering {
    let parse = |s: &str| s.trim_start_matches('$').replace(',', "").parse::<f64>();
    match (parse(a), parse(b)) {
        (Ok(x), Ok(y)) => x.total_cmp(&y),
        _ => a.cmp(b),
    }
}
