//! Sorting a capped query result in memory, by a header click.

use tafiql_core::{QueryResult, Rows, Sort, SortDirection};

fn result(column_type: &str, values: &[Option<&str>]) -> QueryResult {
    let mut rows = Rows::with_width(1);
    for value in values {
        rows.push_row([*value]);
    }
    QueryResult {
        columns: vec!["v".into()],
        column_types: vec![column_type.into()],
        rows,
        ..QueryResult::default()
    }
}

fn sorted(result: &QueryResult, direction: SortDirection) -> Vec<Option<&str>> {
    result
        .sorted_order(Sort {
            column: 0,
            direction,
        })
        .into_iter()
        .map(|row| result.rows.get(row, 0))
        .collect()
}

#[test]
fn numbers_sort_by_value_not_by_text() {
    let r = result("int4", &[Some("10"), Some("9"), Some("-2"), Some("100")]);
    assert_eq!(
        sorted(&r, SortDirection::Ascending),
        [Some("-2"), Some("9"), Some("10"), Some("100")]
    );
    let r = result("numeric", &[Some("1.5"), Some("1.25"), Some("12")]);
    assert_eq!(
        sorted(&r, SortDirection::Descending),
        [Some("12"), Some("1.5"), Some("1.25")]
    );
}

#[test]
fn text_sorts_by_text() {
    let r = result("text", &[Some("b"), Some("a"), Some("c")]);
    assert_eq!(
        sorted(&r, SortDirection::Descending),
        [Some("c"), Some("b"), Some("a")]
    );
}

#[test]
fn nulls_sort_last_in_either_direction() {
    let r = result("int8", &[None, Some("2"), None, Some("1")]);
    assert_eq!(
        sorted(&r, SortDirection::Ascending),
        [Some("1"), Some("2"), None, None]
    );
    assert_eq!(
        sorted(&r, SortDirection::Descending),
        [Some("2"), Some("1"), None, None]
    );
}

#[test]
fn equal_values_keep_their_original_order() {
    let mut rows = Rows::with_width(2);
    for (key, tag) in [("1", "first"), ("0", "x"), ("1", "second")] {
        rows.push_row([Some(key), Some(tag)]);
    }
    let r = QueryResult {
        columns: vec!["k".into(), "tag".into()],
        column_types: vec!["int4".into(), "text".into()],
        rows,
        ..QueryResult::default()
    };
    let order = r.sorted_order(Sort {
        column: 0,
        direction: SortDirection::Descending,
    });
    let tags: Vec<_> = order
        .iter()
        .map(|&row| r.rows.get(row, 1).unwrap())
        .collect();
    assert_eq!(tags, ["first", "second", "x"]);
}

#[test]
fn clicking_a_heading_sorts_ascending_then_descending_then_not_at_all() {
    let asc = |column| Sort {
        column,
        direction: SortDirection::Ascending,
    };
    let desc = |column| Sort {
        column,
        direction: SortDirection::Descending,
    };
    assert_eq!(Sort::after_click(None, 2), Some(asc(2)));
    assert_eq!(Sort::after_click(Some(asc(2)), 2), Some(desc(2)));
    assert_eq!(Sort::after_click(Some(desc(2)), 2), None);
    // Another column starts over.
    assert_eq!(Sort::after_click(Some(desc(1)), 2), Some(asc(2)));
}
