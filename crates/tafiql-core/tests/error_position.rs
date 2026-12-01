//! Turning the character position Postgres reports into line and column,
//! the way a user finds it in the editor.

use tafiql_core::line_and_column;

#[test]
fn a_position_on_the_first_line_is_its_column() {
    assert_eq!(line_and_column("SELECT x", 8), Some((1, 8)));
}

#[test]
fn positions_on_later_lines_count_from_the_line_start() {
    assert_eq!(line_and_column("SELECT\n  *\nFROM nope", 17), Some((3, 6)));
}

#[test]
fn characters_not_bytes_are_counted() {
    // "đ" is two bytes in UTF-8 but one character to Postgres.
    assert_eq!(line_and_column("SELECT 'đ', x", 13), Some((1, 13)));
}

#[test]
fn position_zero_is_not_a_position() {
    assert_eq!(line_and_column("x", 0), None);
}
