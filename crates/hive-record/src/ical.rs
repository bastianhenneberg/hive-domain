//! iCalendar content lines (RFC 5545 3.1) and document fields as `X-HIVE-FIELD-<NAME>`.

use std::fmt::Write as _;

use hive_sync::doc::Value;
use jiff::{Timestamp, civil, tz::TimeZone};

/// Prefix of properties that carry document fields a module does not know.
pub const FIELD_PREFIX: &str = "X-HIVE-FIELD-";

/// One content line with escaped value and parameters, folded, ending in CRLF.
#[must_use]
pub fn line(name: &str, value: &str, params: &[(&str, &str)]) -> String {
    let mut p = icalendar::Property::new(name, value);
    for (k, v) in params {
        p.add_parameter(k, v);
    }
    TryInto::<String>::try_into(p).unwrap_or_default()
}

/// Fold an unfolded content line at 75 octets, on character boundaries; ends in CRLF.
#[must_use]
pub fn fold(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    let mut width = 0;
    for c in raw.chars() {
        let len = c.len_utf8();
        if width + len > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += len;
    }
    out.push_str("\r\n");
    out
}

/// Fold every line of a block (lines separated by `\n`).
#[must_use]
pub fn fold_block(block: &str) -> String {
    block.lines().map(fold).collect()
}

/// `YYYYMMDDTHHMMSSZ`.
#[must_use]
pub fn utc(t: Timestamp) -> String {
    t.strftime("%Y%m%dT%H%M%SZ").to_string()
}

/// Reads `YYYYMMDDTHHMMSSZ`.
#[must_use]
pub fn parse_utc(s: &str) -> Option<Timestamp> {
    let dt = civil::DateTime::strptime("%Y%m%dT%H%M%SZ", s).ok()?;
    TimeZone::UTC.to_timestamp(dt).ok()
}

/// The property name for a document field: `a-z` → `A-Z`, digits kept, `_` → `-`, every other
/// byte `--HH`. Lossless for every name; for names of `a-z0-9_` with single underscores the same
/// as the first tasks form, so older texts read the same.
///
/// An underscore next to another one, or before a byte that is written `--HH`, would read as
/// part of an escape. It is written `--5F`.
#[must_use]
pub fn field_to_prop(field: &str) -> String {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let bytes = field.as_bytes();
    let mut out = String::from(FIELD_PREFIX);
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'a'..=b'z' => out.push(char::from(b.to_ascii_uppercase())),
            b'0'..=b'9' => out.push(char::from(b)),
            b'_' if bytes.get(i + 1).is_none_or(|&next| plain(next)) => out.push('-'),
            _ => {
                let _ = write!(out, "--{b:02X}");
            }
        }
    }
    out
}

/// The document field of an `X-HIVE-FIELD-…` property name (any letter case); `None` when it
/// is not one or names no valid field.
#[must_use]
pub fn prop_to_field(name: &str) -> Option<String> {
    let rest = name
        .get(..FIELD_PREFIX.len())
        .filter(|p| p.eq_ignore_ascii_case(FIELD_PREFIX))
        .and_then(|_| name.get(FIELD_PREFIX.len()..))?
        .as_bytes();
    let mut out = Vec::with_capacity(rest.len());
    let mut i = 0;
    while let Some(&b) = rest.get(i) {
        match b {
            b'-' if rest.get(i + 1) == Some(&b'-') => {
                let hex = std::str::from_utf8(rest.get(i + 2..i + 4)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 4;
            }
            b'-' => {
                out.push(b'_');
                i += 1;
            }
            _ => {
                out.push(b.to_ascii_lowercase());
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok().filter(|f| !f.is_empty())
}

/// The content line for a document field (`VALUE=TEXT|INTEGER|BOOLEAN`, `null` as
/// `X-HIVE-NULL=TRUE`); empty for values iCalendar cannot carry.
#[must_use]
pub fn field_line(field: &str, value: &Value) -> String {
    let name = field_to_prop(field);
    match value {
        Value::Str(s) => line(&name, s, &[("VALUE", "TEXT")]),
        Value::Int(i) => line(&name, &i.to_string(), &[("VALUE", "INTEGER")]),
        Value::Bool(b) => line(
            &name,
            if *b { "TRUE" } else { "FALSE" },
            &[("VALUE", "BOOLEAN")],
        ),
        Value::Null => line(&name, "", &[("X-HIVE-NULL", "TRUE")]),
        Value::Unsupported => String::new(),
    }
}

/// The value of an `X-HIVE-FIELD-…` property from its `VALUE` parameter, whether
/// `X-HIVE-NULL` is set, and its (unescaped) text. `None` for an `INTEGER` that is none.
#[must_use]
pub fn field_value(kind: Option<&str>, null: bool, text: &str) -> Option<Value> {
    if null {
        return Some(Value::Null);
    }
    Some(match kind {
        Some(k) if k.eq_ignore_ascii_case("INTEGER") => Value::Int(text.parse().ok()?),
        Some(k) if k.eq_ignore_ascii_case("BOOLEAN") => {
            Value::Bool(text.eq_ignore_ascii_case("TRUE"))
        }
        _ => Value::Str(text.to_owned()),
    })
}
