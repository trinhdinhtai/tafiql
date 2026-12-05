//! How single values are presented: the Result Grid's local-time tooltip
//! and the Cell Viewer's JSON and hex views.

use std::fmt::{Display, Write as _};

use chrono::{DateTime, TimeZone};

/// `text` as indented JSON, keys in their original order and numbers
/// exactly as written; `None` when it is not JSON.
pub fn pretty_json(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    serde_json::to_string_pretty(&value).ok()
}

/// Bytes per hex dump line.
const DUMP_WIDTH: usize = 16;

/// A `bytea` in PostgreSQL's hex output (`\x00ff…`) as a hex dump: offset,
/// sixteen bytes in two groups of eight, then the printable ASCII. `None`
/// when `text` is not in that format.
pub fn hex_dump(text: &str) -> Option<String> {
    let digits = text.strip_prefix("\\x")?;
    if digits.len() % 2 != 0 {
        return None;
    }
    let bytes = (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(digits.get(i..i + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    let mut dump = String::new();
    for (line, chunk) in bytes.chunks(DUMP_WIDTH).enumerate() {
        if line > 0 {
            dump.push('\n');
        }
        write!(dump, "{:08x} ", line * DUMP_WIDTH).ok()?;
        for i in 0..DUMP_WIDTH {
            if i % 8 == 0 {
                dump.push(' ');
            }
            match chunk.get(i) {
                Some(byte) => write!(dump, "{byte:02x} ").ok()?,
                None => dump.push_str("   "),
            }
        }
        dump.push(' ');
        dump.extend(chunk.iter().map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                b as char
            } else {
                '.'
            }
        }));
    }
    Some(dump)
}

/// A `timestamptz` as PostgreSQL prints it (`2026-12-05 09:56:25+00`) in
/// time zone `tz`, with its offset; `None` for anything else (`infinity`,
/// a date).
pub fn in_time_zone<Tz>(text: &str, tz: &Tz) -> Option<String>
where
    Tz: TimeZone,
    Tz::Offset: Display,
{
    let at = DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%#z").ok()?;
    Some(
        at.with_timezone(tz)
            .format("%Y-%m-%d %H:%M:%S%.f %:z")
            .to_string(),
    )
}
