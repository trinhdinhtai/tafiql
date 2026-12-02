//! The SQL behind Windowed Fetch on PostgreSQL (ADR 0001).
//!
//! Every name is quoted as an identifier and every key value goes in as an
//! escaped literal cast to its column's type, so nothing a table holds can
//! change the shape of a statement.

use crate::table::{BrowseMode, SortDirection, TableInfo, TableRef, WindowQuery};

/// The table's alias in window statements; only ever used qualified
/// (`alias.*`), so no column name can shadow it.
const ROW_ALIAS: &str = "tafiql_row";

fn keyword(direction: SortDirection) -> &'static str {
    match direction {
        SortDirection::Ascending => "ASC",
        SortDirection::Descending => "DESC",
    }
}

/// `name` as a quoted identifier.
pub(crate) fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// `value` as an escape-string literal: the same text whatever
/// `standard_conforming_strings` says.
fn quote_literal(value: &str) -> String {
    format!("E'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
}

/// `schema.name`, both quoted.
pub(crate) fn qualified(table: &TableRef) -> String {
    format!(
        "{}.{}",
        quote_ident(&table.schema),
        quote_ident(&table.name)
    )
}

/// The statement that serves `query` from `info`'s table.
pub(crate) fn window_sql(info: &TableInfo, query: &WindowQuery) -> String {
    let columns: Vec<_> = info.columns.iter().map(|c| quote_ident(&c.name)).collect();
    let mut sql = format!(
        "SELECT {} FROM {} AS {ROW_ALIAS}",
        columns.join(", "),
        qualified(&info.table)
    );
    let direction = query.sort.map_or(SortDirection::Ascending, |s| s.direction);
    let dir = keyword(direction);

    let order: Vec<String> = match info.browse_mode() {
        BrowseMode::Keyset => {
            let key = info.key_columns(query.sort);
            // The sort column leads the key and, unlike the primary key, may
            // hold NULLs, which sort last in either direction.
            let nullable_lead = key.len() > info.primary_key.len();
            if let Some(after) = &query.after {
                sql.push_str(" WHERE ");
                sql.push_str(&keyset_predicate(
                    info,
                    &key,
                    after,
                    direction,
                    nullable_lead,
                ));
            }
            key.iter()
                .enumerate()
                .map(|(i, &col)| {
                    let nulls = if i == 0 && nullable_lead {
                        " NULLS LAST"
                    } else {
                        ""
                    };
                    format!("{} {dir}{nulls}", quote_ident(&info.columns[col].name))
                })
                .collect()
        }
        BrowseMode::Offset => {
            let sorted = query.sort.map(|sort| {
                format!(
                    "{} {dir} NULLS LAST",
                    quote_ident(&info.columns[sort.column].name)
                )
            });
            // A total order makes offsets repeatable between windows: the
            // physical one where rows have it, else the whole row as text
            // (rows equal in it are indistinguishable anyway).
            let tiebreak = if info.has_physical_order {
                "ctid".to_string()
            } else {
                format!("ROW({ROW_ALIAS}.*)::text")
            };
            sorted.into_iter().chain([tiebreak]).collect()
        }
    };
    if !order.is_empty() {
        sql.push_str(" ORDER BY ");
        sql.push_str(&order.join(", "));
    }
    sql.push_str(&format!(" OFFSET {} LIMIT {}", query.skip, query.limit));
    sql
}

/// Rows strictly after `after` in key order.
fn keyset_predicate(
    info: &TableInfo,
    key: &[usize],
    after: &[Option<String>],
    direction: SortDirection,
    nullable_lead: bool,
) -> String {
    let op = match direction {
        SortDirection::Ascending => ">",
        SortDirection::Descending => "<",
    };
    let name = |col: usize| quote_ident(&info.columns[col].name);
    let value = |col: usize, text: &Option<String>| match text {
        Some(text) => format!("{}::{}", quote_literal(text), info.columns[col].type_name),
        None => "NULL".to_string(),
    };
    let row_compare = |cols: &[usize], values: &[Option<String>]| {
        let names: Vec<_> = cols.iter().map(|&c| name(c)).collect();
        let values: Vec<_> = cols.iter().zip(values).map(|(&c, v)| value(c, v)).collect();
        format!("({}) {op} ({})", names.join(", "), values.join(", "))
    };

    if !nullable_lead {
        return row_compare(key, after);
    }
    let lead = name(key[0]);
    match &after[0] {
        // Past a NULL: only NULLs remain, ordered by the primary key.
        None => format!(
            "({lead} IS NULL AND {})",
            row_compare(&key[1..], &after[1..])
        ),
        // Past a value: later values, then every NULL.
        Some(_) => format!("({lead} IS NULL OR {})", row_compare(key, after)),
    }
}
