//! Task fields that have an iCalendar property of their own (RFC 5545): `PRIORITY`, `COMPLETED`,
//! `RELATED-TO`, `DTSTART`, `RRULE`.
//!
//! Such a property can be in two places: as our field, or, from an import or an older version,
//! as a line in `ical_extra`. The field counts first. The line is read when there is no field,
//! and it stays word for word until someone changes the value (`PRIORITY:4` is not one of ours).

use hive_record::ical::{line, parse_utc, utc};
use hive_record::text::check_line;
use hive_sync::doc::{DocView, Value};
use hive_sync::envelope::DocumentId;
use icalendar::parser::{read_calendar, unfold};

use crate::fields::{COMPLETED_AT, PARENT_ID, PRIORITY, RRULE, SCHEDULED};
use crate::{Due, Priority};

const RULE_MAX: usize = 500;

/// A field with its iCalendar property.
pub(crate) struct Standard {
    pub field: &'static str,
    prop: &'static str,
    /// The unfolded content line for a stored value; `None` when iCalendar has no word for it.
    write: fn(&Value) -> Option<String>,
    /// The stored value a line stands for; `None` when the line is none of ours.
    read: fn(&Line) -> Option<Value>,
}

/// A content line, taken apart.
struct Line {
    params: Vec<(String, String)>,
    value: String,
}

impl Line {
    fn param(&self, key: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

pub(crate) const STANDARDS: [Standard; 5] = [
    Standard {
        field: PRIORITY,
        prop: "PRIORITY",
        write: |value| {
            let number = match Priority::from_key(value.as_str()?) {
                Priority::Urgent => "1",
                Priority::High => "3",
                Priority::Medium => "5",
                Priority::Low => "7",
                Priority::Unknown(_) => return None,
            };
            Some(line("PRIORITY", number, &[]))
        },
        read: |line| {
            let priority = match line.value.trim().parse::<u8>().ok()? {
                0 => return Some(Value::Null),
                1 | 2 => Priority::Urgent,
                3 | 4 => Priority::High,
                5 => Priority::Medium,
                6..=9 => Priority::Low,
                _ => return None,
            };
            Some(Value::Str(priority.as_str().to_owned()))
        },
    },
    Standard {
        field: COMPLETED_AT,
        prop: "COMPLETED",
        write: |value| {
            let at = hive_record::ts(Some(value.clone()))?;
            Some(line("COMPLETED", &utc(at), &[]))
        },
        read: |line| parse_utc(&line.value).map(hive_record::ms),
    },
    Standard {
        field: PARENT_ID,
        prop: "RELATED-TO",
        write: |value| Some(line("RELATED-TO", value.as_str()?, &[])),
        read: |line| {
            let parent = line
                .param("RELTYPE")
                .is_none_or(|t| t.eq_ignore_ascii_case("PARENT"));
            let id: DocumentId = line.value.parse().ok().filter(|_| parent)?;
            Some(Value::Str(id.to_string()))
        },
    },
    Standard {
        field: SCHEDULED,
        prop: "DTSTART",
        write: |value| {
            let start: Due = value.as_str()?.parse().ok()?;
            let form = start.to_ical();
            Some(line("DTSTART", &form.value, &form.params()))
        },
        read: |line| {
            let is_date = line
                .param("VALUE")
                .is_some_and(|v| v.eq_ignore_ascii_case("DATE"));
            let start = Due::from_ical(&line.value, is_date, line.param("TZID")).ok()?;
            Some(Value::Str(start.to_string()))
        },
    },
    Standard {
        field: RRULE,
        prop: "RRULE",
        write: |value| Some(line("RRULE", value.as_str()?, &[])),
        read: |line| is_rule(&line.value).then(|| Value::Str(line.value.clone())),
    },
];

impl Standard {
    /// The value a raw content line stands for, if it is this property and one of ours.
    pub fn read(&self, raw: &str) -> Option<Value> {
        let name = raw.split([':', ';']).next()?;
        if !name.eq_ignore_ascii_case(self.prop) {
            return None;
        }
        (self.read)(&take_apart(raw)?)
    }

    /// The folded content line for a stored value.
    pub fn write(&self, value: &Value) -> Option<String> {
        (self.write)(value)
    }

    /// Whether a line says the same as our field: `value` written out and read back.
    pub fn same(&self, value: &Value, raw: &str) -> bool {
        self.write(value)
            .and_then(|written| self.read(unfold(&written).trim_end()))
            .is_some_and(|ours| self.read(raw) == Some(ours))
    }

    /// The first line of this property that is one of ours.
    pub fn find(&self, lines: &[String]) -> Option<(usize, Value)> {
        lines
            .iter()
            .enumerate()
            .find_map(|(i, raw)| Some((i, self.read(raw)?)))
    }
}

fn take_apart(raw: &str) -> Option<Line> {
    let text = format!("BEGIN:VCALENDAR\r\n{raw}\r\nEND:VCALENDAR\r\n");
    let unfolded = unfold(&text);
    let calendar = read_calendar(&unfolded).ok()?;
    let property = calendar
        .properties
        .first()
        .or_else(|| calendar.components.first()?.properties.first())?;
    Some(Line {
        params: property
            .params
            .iter()
            .filter_map(|p| {
                Some((
                    p.key.as_str().to_owned(),
                    p.val.as_ref()?.as_str().to_owned(),
                ))
            })
            .collect(),
        value: property.val.as_str().to_owned(),
    })
}

/// Whether a text can be a recurrence rule. Only its form: `hive-calendar` reads such rules.
pub(crate) fn is_rule(text: &str) -> bool {
    let part = |p: &str| {
        p.split_once('=').is_some_and(|(name, value)| {
            !value.is_empty() && !name.is_empty() && name.bytes().all(|b| b.is_ascii_uppercase())
        })
    };
    check_line(text, RULE_MAX).is_ok()
        && text.split(';').all(part)
        && text.split(';').any(|p| p.starts_with("FREQ="))
}

/// A stored field, or else what a kept line says. A field of another form than ours is neither.
pub(crate) fn value_or_line(view: &DocView, field: &str, lines: &[String]) -> Option<Value> {
    match view.value(field) {
        Some(value) if value != Value::Null => Some(value),
        _ => STANDARDS
            .iter()
            .find(|s| s.field == field)
            .and_then(|s| s.find(lines))
            .map(|(_, value)| value)
            .filter(|value| *value != Value::Null),
    }
}
