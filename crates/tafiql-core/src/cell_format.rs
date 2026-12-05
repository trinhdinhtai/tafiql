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

/// A `timestamptz` (see [`in_time_zone`]) the way PostgreSQL prints it in
/// UTC (`2026-12-05 09:56:25.5+00`), whatever the session's time zone, so
/// the grid shows timestamps as stored without changing the session.
pub fn in_utc(text: &str) -> Option<String> {
    let at = DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%#z")
        .ok()?
        .with_timezone(&chrono::Utc);
    let fraction = format!("{:09}", at.timestamp_subsec_nanos());
    let fraction = fraction.trim_end_matches('0');
    let dot = if fraction.is_empty() { "" } else { "." };
    Some(format!(
        "{}{dot}{fraction}+00",
        at.format("%Y-%m-%d %H:%M:%S")
    ))
}

/// A `timestamptz` (see [`in_time_zone`]) in this machine's local time.
pub fn in_local_time(text: &str) -> Option<String> {
    in_time_zone(text, &chrono::Local)
}

/// How a column's values are presented, from its type as either the wire
/// (`int4`) or the catalog (`integer`) spells it. Only these kinds are
/// shown differently from plain text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    /// Right-aligned.
    Number,
    Bool,
    /// Shown in UTC, with local time on hover.
    Timestamptz,
    /// Pretty-printed in the Cell Viewer.
    Json,
    /// A hex dump in the Cell Viewer.
    Bytea,
    Text,
}

impl ValueKind {
    pub fn of(type_name: &str) -> Self {
        let base = type_name.split('(').next().unwrap_or_default().trim();
        match base {
            "int2" | "int4" | "int8" | "smallint" | "integer" | "bigint" | "float4" | "float8"
            | "real" | "double precision" | "numeric" | "decimal" | "oid" | "money" => Self::Number,
            "bool" | "boolean" => Self::Bool,
            "timestamptz" | "timestamp with time zone" => Self::Timestamptz,
            "json" | "jsonb" => Self::Json,
            "bytea" => Self::Bytea,
            _ => Self::Text,
        }
    }

    /// The Cell Viewer's formatted view of `value`: pretty JSON or a hex
    /// dump; `None` for kinds shown as text, or a value that won't format.
    pub fn formatted(self, value: &str) -> Option<String> {
        match self {
            Self::Json => pretty_json(value),
            Self::Bytea => hex_dump(value),
            _ => None,
        }
    }
}
