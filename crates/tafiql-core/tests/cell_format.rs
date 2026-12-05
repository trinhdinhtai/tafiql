//! How the Result Grid and the Cell Viewer present single values.

use chrono::FixedOffset;
use tafiql_core::{hex_dump, in_time_zone, in_utc, pretty_json};

#[test]
fn json_is_pretty_printed_keeping_key_order_and_exact_numbers() {
    assert_eq!(
        pretty_json(r#"{"z":1,"a":[true,null],"n":12345678901234567890.5}"#).as_deref(),
        Some(
            "{\n  \"z\": 1,\n  \"a\": [\n    true,\n    null\n  ],\n  \"n\": 12345678901234567890.5\n}"
        )
    );
}

#[test]
fn text_that_is_not_json_is_not_pretty_printed() {
    assert_eq!(pretty_json("{not json"), None);
}

#[test]
fn bytea_is_dumped_as_offset_hex_and_printable_ascii() {
    let bytes: String = (0x41u8..0x41 + 18).map(|b| format!("{b:02x}")).collect();
    let dump = hex_dump(&format!(r"\x{bytes}00ff")).unwrap();
    assert_eq!(
        dump,
        "00000000  41 42 43 44 45 46 47 48  49 4a 4b 4c 4d 4e 4f 50  ABCDEFGHIJKLMNOP\n\
         00000010  51 52 00 ff                                       QR.."
    );
}

#[test]
fn an_empty_bytea_dumps_to_nothing_and_non_hex_text_is_refused() {
    assert_eq!(hex_dump(r"\x").as_deref(), Some(""));
    assert_eq!(hex_dump("plain text"), None);
    assert_eq!(hex_dump(r"\x0g"), None);
}

#[test]
fn a_utc_timestamp_converts_to_a_given_time_zone() {
    let hanoi = FixedOffset::east_opt(7 * 3600).unwrap();
    assert_eq!(
        in_time_zone("2026-12-05 09:56:25+00", &hanoi).as_deref(),
        Some("2026-12-05 16:56:25 +07:00")
    );
    assert_eq!(
        in_time_zone("2026-12-31 23:30:00.125+00", &hanoi).as_deref(),
        Some("2027-01-01 06:30:00.125 +07:00")
    );
}

#[test]
fn values_that_are_not_timestamps_do_not_convert() {
    let utc = FixedOffset::east_opt(0).unwrap();
    assert_eq!(in_time_zone("infinity", &utc), None);
    assert_eq!(in_time_zone("2026-12-05", &utc), None);
}

#[test]
fn a_timestamp_in_any_session_time_zone_shows_as_utc() {
    assert_eq!(
        in_utc("2026-12-05 16:56:25+07").as_deref(),
        Some("2026-12-05 09:56:25+00")
    );
    assert_eq!(
        in_utc("2026-12-05 15:26:25.5+05:30").as_deref(),
        Some("2026-12-05 09:56:25.5+00")
    );
    assert_eq!(in_utc("infinity"), None);
}
