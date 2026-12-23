//! VEVENT export and import (RFC 5545). iCalendar is a view, not a sync format.
//!
//! - `UID` is the event id. A series is one main VEVENT plus one VEVENT per changed occurrence
//!   (`RECURRENCE-ID`), as other programs expect. Exception VEVENTs carry the series' values for
//!   fields the occurrence does not change; on import a field equal to the series counts as
//!   unchanged, so a round trip does not freeze the series' title into every exception.
//! - `RECURRENCE-ID` and `EXDATE` are written for the occurrence they belong to now (after the
//!   series moved), so other programs do not orphan them.
//! - Fields iCalendar has no property for go out as `X-HIVE-…`; unknown document fields as
//!   `X-HIVE-FIELD-<NAME>` with `VALUE=TEXT|INTEGER|BOOLEAN`. Other properties, `VALARM`s and
//!   `VTIMEZONE`s are kept word for word.
//! - Import changes only fields that differ from the state the export was made from
//!   (`X-HIVE-HEADS`).
//! - `RECURRENCE-ID;RANGE=THISANDFUTURE` is refused ([`CalendarError::Unsupported`]) instead of
//!   being read as a single exception.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use hive_sync::doc::{DocStore, DocView, Edit, Replica, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal, Space};
use hive_time::TimeValue;
use icalendar::parser::{Component, Property, read_calendar, unfold};
use jiff::{Timestamp, civil, tz::TimeZone};

use crate::SCHEMA_MAJOR;
use crate::doc::{ms, opt_str, write};
use crate::error::CalendarError;
use crate::event::{
    Alarm, Attendee, Event, EventDuration, EventEnd, EventStatus, NewEvent, Override,
    check_description, check_location, check_times, check_title, full_edits, load_event,
    status_value, time_value,
};
use crate::expand::current_keys;
use crate::fields::{
    ALARM, ATTENDEE, CALENDAR_ID, CREATED_AT, DELETED_AT, DELETED_BY, DESCRIPTION, DURATION, END,
    EXDATE, ICAL_EXTRA, KIND_EVENT, LOCATION, ORGANIZER, OV_DESCRIPTION, OV_END, OV_EXTRA,
    OV_LOCATION, OV_START, OV_STATUS, OV_TITLE, OVERRIDE, RDATE, RRULE, START, STATUS, TITLE,
    UPDATED_AT, VTIMEZONE, override_field,
};
use crate::key::OccurrenceKey;

const FIELD_PREFIX: &str = "X-HIVE-FIELD-";

/// One event of an iCalendar text: the main VEVENT and its exceptions (same `UID`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct IcsEvent {
    /// `UID`.
    pub id: DocumentId,
    /// `X-HIVE-SPACE`.
    pub space: Option<Space>,
    /// `X-HIVE-CALENDAR-ID`.
    pub calendar_id: Option<DocumentId>,
    /// `X-HIVE-SCHEMA`.
    pub schema: Option<i64>,
    /// `SUMMARY`.
    pub title: String,
    /// `DESCRIPTION`.
    pub description: String,
    /// `LOCATION`.
    pub location: String,
    /// `STATUS`.
    pub status: Option<EventStatus>,
    /// `DTSTART`.
    pub start: TimeValue,
    /// `DTEND` or `DURATION`.
    pub end: EventEnd,
    /// `RRULE`, as written.
    pub rule_text: Option<String>,
    /// `EXDATE`.
    pub exdates: BTreeSet<OccurrenceKey>,
    /// `RDATE`.
    pub rdates: BTreeSet<OccurrenceKey>,
    /// Exception VEVENTs by `RECURRENCE-ID`.
    pub overrides: BTreeMap<OccurrenceKey, Override>,
    /// `ATTENDEE` lines by address.
    pub attendees: BTreeMap<String, String>,
    /// `ORGANIZER` line.
    pub organizer: Option<String>,
    /// `VALARM` blocks by key.
    pub alarms: BTreeMap<String, String>,
    /// `VTIMEZONE` blocks of the text.
    pub vtimezone: Option<String>,
    /// `X-HIVE-DELETED-AT` (`Some(None)` = present and empty).
    pub deleted_at: Option<Option<Timestamp>>,
    /// `X-HIVE-DELETED-BY`.
    pub deleted_by: Option<Option<String>>,
    /// `X-HIVE-CREATED-AT`, else `CREATED`.
    pub created_at: Option<Timestamp>,
    /// `X-HIVE-UPDATED-AT`, else `LAST-MODIFIED`.
    pub updated_at: Option<Timestamp>,
    /// `X-HIVE-HEADS`.
    pub heads: Vec<ChangeHash>,
    /// `X-HIVE-FIELD-<NAME>`.
    pub extra: BTreeMap<String, Value>,
    /// Other properties and components, as unfolded content lines.
    pub foreign: Vec<String>,
}

// ---- writing ------------------------------------------------------------------------------

fn line(name: &str, value: &str, params: &[(&str, &str)]) -> String {
    let mut p = icalendar::Property::new(name, value);
    for (k, v) in params {
        p.add_parameter(k, v);
    }
    TryInto::<String>::try_into(p).unwrap_or_default()
}

fn time_line(name: &str, t: &TimeValue) -> String {
    let f = t.to_ical();
    line(name, &f.value, &f.params())
}

/// Fold an unfolded content line at 75 octets (RFC 5545 3.1), on character boundaries.
fn fold(raw: &str) -> String {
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

fn fold_block(block: &str) -> String {
    block.lines().map(fold).collect()
}

fn utc(t: Timestamp) -> String {
    t.strftime("%Y%m%dT%H%M%SZ").to_string()
}

fn parse_utc(s: &str) -> Option<Timestamp> {
    let dt = civil::DateTime::strptime("%Y%m%dT%H%M%SZ", s).ok()?;
    TimeZone::UTC.to_timestamp(dt).ok()
}

/// `a-z` → `A-Z`, digits kept, `_` → `-`, anything else `--HH` (hex of each byte), so every
/// field name survives as a property name.
fn field_to_prop(field: &str) -> String {
    let mut out = String::from(FIELD_PREFIX);
    for b in field.bytes() {
        match b {
            b'a'..=b'z' => out.push(char::from(b.to_ascii_uppercase())),
            b'0'..=b'9' => out.push(char::from(b)),
            b'_' => out.push('-'),
            _ => {
                let _ = write!(out, "--{b:02X}");
            }
        }
    }
    out
}

fn prop_to_field(name: &str) -> Option<String> {
    let rest = name.strip_prefix(FIELD_PREFIX)?.as_bytes();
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

fn end_lines(end: &EventEnd) -> String {
    match end {
        EventEnd::At(t) => time_line("DTEND", t),
        EventEnd::For(d) => line("DURATION", &d.to_string(), &[]),
        EventEnd::Open => String::new(),
    }
}

/// The end an occurrence starting at `occ` has without its own end (wall clock shift).
fn natural_end(event_start: &TimeValue, end: &EventEnd, occ: &TimeValue) -> Option<TimeValue> {
    let EventEnd::At(series_end) = end else {
        return None;
    };
    let shift = |from: civil::DateTime, to: civil::DateTime, at: civil::DateTime| {
        to.since((jiff::Unit::Day, from))
            .ok()
            .and_then(|len| at.checked_add(len).ok())
    };
    Some(match (event_start, series_end, occ) {
        (TimeValue::Date(from), TimeValue::Date(to), TimeValue::Date(at)) => {
            TimeValue::Date(at.checked_add(*to - *from).ok()?)
        }
        (TimeValue::Floating(from), TimeValue::Floating(to), TimeValue::Floating(at)) => {
            TimeValue::Floating(shift(*from, *to, *at)?)
        }
        (TimeValue::Utc(from), TimeValue::Utc(to), TimeValue::Utc(at)) => {
            TimeValue::Utc(shift(*from, *to, *at)?)
        }
        (
            TimeValue::Zoned { local: from, tzid },
            TimeValue::Zoned {
                local: to,
                tzid: tz_end,
            },
            TimeValue::Zoned {
                local: at,
                tzid: tz_occ,
            },
        ) if tzid == tz_end && tz_end == tz_occ => TimeValue::Zoned {
            local: shift(*from, *to, *at)?,
            tzid: tzid.clone(),
        },
        _ => return None,
    })
}

fn x_lines(event: &Event) -> String {
    let mut out = String::new();
    out.push_str(&line(
        "X-HIVE-SPACE",
        &event.space.to_string(),
        &[("VALUE", "TEXT")],
    ));
    if let Some(c) = event.calendar_id {
        out.push_str(&line(
            "X-HIVE-CALENDAR-ID",
            &c.to_string(),
            &[("VALUE", "TEXT")],
        ));
    }
    out.push_str(&line(
        "X-HIVE-SCHEMA",
        &event.schema.to_string(),
        &[("VALUE", "INTEGER")],
    ));
    out.push_str(&line(
        "X-HIVE-DELETED-AT",
        &event
            .deleted_at
            .map(|t| t.as_millisecond().to_string())
            .unwrap_or_default(),
        &[],
    ));
    out.push_str(&line(
        "X-HIVE-DELETED-BY",
        event.deleted_by.as_deref().unwrap_or_default(),
        &[("VALUE", "TEXT")],
    ));
    for (name, t) in [
        ("X-HIVE-CREATED-AT", event.created_at),
        ("X-HIVE-UPDATED-AT", event.updated_at),
    ] {
        if let Some(t) = t {
            out.push_str(&line(
                name,
                &t.as_millisecond().to_string(),
                &[("VALUE", "INTEGER")],
            ));
        }
    }
    let heads: Vec<String> = event.heads.iter().map(ToString::to_string).collect();
    out.push_str(&line("X-HIVE-HEADS", &heads.join(","), &[]));
    for (field, value) in &event.extra {
        let name = field_to_prop(field);
        match value {
            Value::Str(s) => out.push_str(&line(&name, s, &[("VALUE", "TEXT")])),
            Value::Int(i) => out.push_str(&line(&name, &i.to_string(), &[("VALUE", "INTEGER")])),
            Value::Bool(b) => out.push_str(&line(
                &name,
                if *b { "TRUE" } else { "FALSE" },
                &[("VALUE", "BOOLEAN")],
            )),
            Value::Null => out.push_str(&line(&name, "", &[("X-HIVE-NULL", "TRUE")])),
            Value::Unsupported => {}
        }
    }
    out
}

/// Export an event as a VCALENDAR: the main VEVENT and one VEVENT per changed occurrence.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "one line per property keeps the mapping readable"
)]
pub fn to_ics(event: &Event) -> String {
    let mut out = String::from(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Hive Mind//hive-calendar//EN\r\n",
    );
    if let Some(tz) = &event.vtimezone {
        out.push_str(&fold_block(tz));
    }
    let uid = line("UID", &event.id.to_string(), &[]);
    let stamp = event
        .updated_at
        .or(event.created_at)
        .map(|t| line("DTSTAMP", &utc(t), &[]));
    out.push_str("BEGIN:VEVENT\r\n");
    out.push_str(&uid);
    out.push_str(stamp.as_deref().unwrap_or_default());
    if let Some(t) = event.created_at {
        out.push_str(&line("CREATED", &utc(t), &[]));
    }
    if let Some(t) = event.updated_at {
        out.push_str(&line("LAST-MODIFIED", &utc(t), &[]));
    }
    out.push_str(&line("SUMMARY", &event.title, &[]));
    if !event.description.is_empty() {
        out.push_str(&line("DESCRIPTION", &event.description, &[]));
    }
    if !event.location.is_empty() {
        out.push_str(&line("LOCATION", &event.location, &[]));
    }
    if let Some(s) = event.status {
        out.push_str(&line("STATUS", s.as_ical(), &[]));
    }
    if let Some(s) = &event.start {
        out.push_str(&time_line("DTSTART", s));
    }
    out.push_str(&end_lines(&event.end));
    if let Some(r) = &event.rule_text {
        out.push_str(&line("RRULE", r, &[]));
    }
    let current = current_keys(event);
    let now = |k: &OccurrenceKey| current.get(k).unwrap_or(k).clone();
    let start = event
        .start
        .clone()
        .unwrap_or(TimeValue::Date(civil::Date::default()));
    for k in &event.exdates {
        out.push_str(&time_line("EXDATE", &now(k).to_time(&start)));
    }
    for k in &event.rdates {
        out.push_str(&time_line("RDATE", &k.to_time(&start)));
    }
    if let Some(o) = &event.organizer {
        out.push_str(&fold(o));
    }
    for a in event.attendees.values() {
        out.push_str(&fold(a.line()));
    }
    out.push_str(&x_lines(event));
    for raw in &event.ical_extra {
        out.push_str(&fold(raw));
    }
    for a in event.alarms.values() {
        out.push_str(&fold_block(&a.block));
    }
    out.push_str("END:VEVENT\r\n");
    for (k, ov) in &event.overrides {
        let rid = now(k).to_time(&start);
        let occ_start = ov.start.clone().unwrap_or_else(|| rid.clone());
        out.push_str("BEGIN:VEVENT\r\n");
        out.push_str(&uid);
        out.push_str(stamp.as_deref().unwrap_or_default());
        out.push_str(&time_line("RECURRENCE-ID", &rid));
        out.push_str(&time_line("DTSTART", &occ_start));
        match (&ov.end, &event.end) {
            (Some(e), _) => out.push_str(&time_line("DTEND", e)),
            (None, EventEnd::For(d)) => out.push_str(&line("DURATION", &d.to_string(), &[])),
            (None, end) => {
                if let Some(e) = natural_end(&start, end, &occ_start) {
                    out.push_str(&time_line("DTEND", &e));
                }
            }
        }
        out.push_str(&line(
            "SUMMARY",
            ov.title.as_deref().unwrap_or(&event.title),
            &[],
        ));
        let desc = ov.description.as_deref().unwrap_or(&event.description);
        if !desc.is_empty() {
            out.push_str(&line("DESCRIPTION", desc, &[]));
        }
        let loc = ov.location.as_deref().unwrap_or(&event.location);
        if !loc.is_empty() {
            out.push_str(&line("LOCATION", loc, &[]));
        }
        if let Some(s) = ov.status.or(event.status) {
            out.push_str(&line("STATUS", s.as_ical(), &[]));
        }
        for raw in &ov.extra {
            out.push_str(&fold(raw));
        }
        out.push_str("END:VEVENT\r\n");
    }
    out.push_str("END:VCALENDAR\r\n");
    out
}

// ---- reading ------------------------------------------------------------------------------

fn invalid(what: &str) -> CalendarError {
    CalendarError::Ics(what.to_owned())
}

fn raw_line(p: &Property<'_>) -> Result<String, CalendarError> {
    let prop = icalendar::Property::from(p.clone());
    let folded: String = TryInto::<String>::try_into(prop).map_err(|_| invalid(p.name.as_str()))?;
    Ok(unfold(&folded).trim_end_matches(['\r', '\n']).to_owned())
}

fn raw_block(c: &Component<'_>) -> Result<String, CalendarError> {
    let mut lines = vec![format!("BEGIN:{}", c.name.as_str())];
    for p in &c.properties {
        lines.push(raw_line(p)?);
    }
    for sub in &c.components {
        lines.push(raw_block(sub)?);
    }
    lines.push(format!("END:{}", c.name.as_str()));
    Ok(lines.join("\n"))
}

fn param(p: &Property<'_>, key: &str) -> Option<String> {
    p.params
        .iter()
        .find(|x| x.key.as_str().eq_ignore_ascii_case(key))
        .and_then(|x| x.val.as_ref().map(|v| v.as_str().to_owned()))
}

fn times(p: &Property<'_>) -> Result<Vec<TimeValue>, CalendarError> {
    let is_date = param(p, "VALUE").is_some_and(|x| x.eq_ignore_ascii_case("DATE"));
    let tzid = param(p, "TZID");
    p.val
        .as_str()
        .split(',')
        .map(|v| {
            TimeValue::from_ical(v.trim(), is_date, tzid.as_deref()).map_err(CalendarError::from)
        })
        .collect()
}

fn one_time(p: &Property<'_>) -> Result<TimeValue, CalendarError> {
    times(p)?
        .into_iter()
        .next()
        .ok_or_else(|| invalid(p.name.as_str()))
}

fn collect<'a>(components: &'a [Component<'a>], name: &str, out: &mut Vec<&'a Component<'a>>) {
    for c in components {
        if c.name.as_str().eq_ignore_ascii_case(name) {
            out.push(c);
        } else {
            collect(&c.components, name, out);
        }
    }
}

fn find_prop<'a>(c: &'a Component<'a>, name: &str) -> Option<&'a Property<'a>> {
    c.properties
        .iter()
        .find(|p| p.name.as_str().eq_ignore_ascii_case(name))
}

/// Parse an iCalendar text into its events (VEVENTs grouped by `UID`).
///
/// # Errors
/// [`CalendarError::Ics`] when it is not iCalendar, a `UID` is not an event id, or a time
/// cannot be read; [`CalendarError::Unsupported`] for `RANGE=THISANDFUTURE`.
pub fn parse_ics(text: &str) -> Result<Vec<IcsEvent>, CalendarError> {
    let unfolded = unfold(text);
    let calendar = read_calendar(&unfolded).map_err(|_| invalid("not iCalendar"))?;
    let mut vevents = Vec::new();
    collect(&calendar.components, "VEVENT", &mut vevents);
    let mut vtimezones = Vec::new();
    collect(&calendar.components, "VTIMEZONE", &mut vtimezones);
    let vtimezone = if vtimezones.is_empty() {
        None
    } else {
        Some(
            vtimezones
                .iter()
                .map(|c| raw_block(c))
                .collect::<Result<Vec<_>, _>>()?
                .join("\n"),
        )
    };
    let mut masters = Vec::new();
    let mut exceptions = Vec::new();
    for v in vevents {
        if find_prop(v, "RECURRENCE-ID").is_some() {
            exceptions.push(v);
        } else {
            masters.push(v);
        }
    }
    let mut events = Vec::new();
    for m in masters {
        let mut e = read_master(m)?;
        e.vtimezone.clone_from(&vtimezone);
        events.push(e);
    }
    for x in exceptions {
        let uid: DocumentId = find_prop(x, "UID")
            .ok_or_else(|| invalid("no UID"))?
            .val
            .as_str()
            .parse()
            .map_err(|_| invalid("UID is not an event id"))?;
        let e = events
            .iter_mut()
            .find(|e| e.id == uid)
            .ok_or_else(|| invalid("RECURRENCE-ID without its series"))?;
        let (key, ov) = read_exception(x, e)?;
        if ov != Override::default() {
            e.overrides.insert(key, ov);
        }
    }
    Ok(events)
}

#[expect(
    clippy::too_many_lines,
    reason = "one match arm per property keeps the mapping readable"
)]
fn read_master(c: &Component<'_>) -> Result<IcsEvent, CalendarError> {
    let mut v = IcsEvent {
        id: DocumentId::new(Timestamp::UNIX_EPOCH, [0; 10]),
        space: None,
        calendar_id: None,
        schema: None,
        title: String::new(),
        description: String::new(),
        location: String::new(),
        status: None,
        start: TimeValue::Date(civil::Date::default()),
        end: EventEnd::Open,
        rule_text: None,
        exdates: BTreeSet::new(),
        rdates: BTreeSet::new(),
        overrides: BTreeMap::new(),
        attendees: BTreeMap::new(),
        organizer: None,
        alarms: BTreeMap::new(),
        vtimezone: None,
        deleted_at: None,
        deleted_by: None,
        created_at: None,
        updated_at: None,
        heads: Vec::new(),
        extra: BTreeMap::new(),
        foreign: Vec::new(),
    };
    let mut uid = None;
    let mut start = None;
    let mut created = None;
    let mut modified = None;
    for p in &c.properties {
        let name = p.name.as_str().to_ascii_uppercase();
        let val = p.val.as_str();
        match name.as_str() {
            "UID" => uid = Some(val.parse().map_err(|_| invalid("UID is not an event id"))?),
            "SUMMARY" => val.clone_into(&mut v.title),
            "DESCRIPTION" => val.clone_into(&mut v.description),
            "LOCATION" => val.clone_into(&mut v.location),
            "STATUS" => v.status = EventStatus::from_ical(val),
            "DTSTART" => start = Some(one_time(p)?),
            "DTEND" => v.end = EventEnd::At(one_time(p)?),
            "DURATION" => v.end = EventEnd::For(val.parse::<EventDuration>()?),
            "RRULE" => v.rule_text = Some(val.to_owned()),
            "EXDATE" => v.exdates.extend(times(p)?.iter().map(OccurrenceKey::of)),
            "RDATE" if param(p, "VALUE").is_some_and(|x| x.eq_ignore_ascii_case("PERIOD")) => {
                v.foreign.push(raw_line(p)?);
            }
            "RDATE" => v.rdates.extend(times(p)?.iter().map(OccurrenceKey::of)),
            "ATTENDEE" => {
                let raw = raw_line(p)?;
                match Attendee::from_line(&raw) {
                    Some(a) => {
                        v.attendees.insert(a.address, raw);
                    }
                    None => v.foreign.push(raw),
                }
            }
            "ORGANIZER" => v.organizer = Some(raw_line(p)?),
            "DTSTAMP" => {}
            "CREATED" => created = parse_utc(val),
            "LAST-MODIFIED" => modified = parse_utc(val),
            "X-HIVE-HEADS" => {
                v.heads = val
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(|s| s.parse().map_err(|_| invalid("X-HIVE-HEADS")))
                    .collect::<Result<_, _>>()?;
            }
            "X-HIVE-SPACE" => v.space = Some(val.parse().map_err(|_| invalid("X-HIVE-SPACE"))?),
            "X-HIVE-CALENDAR-ID" => {
                v.calendar_id = Some(val.parse().map_err(|_| invalid("X-HIVE-CALENDAR-ID"))?);
            }
            "X-HIVE-SCHEMA" => v.schema = Some(val.parse().map_err(|_| invalid("X-HIVE-SCHEMA"))?),
            "X-HIVE-DELETED-AT" => {
                v.deleted_at = Some(if val.is_empty() {
                    None
                } else {
                    let ms: i64 = val.parse().map_err(|_| invalid("X-HIVE-DELETED-AT"))?;
                    Some(
                        Timestamp::from_millisecond(ms)
                            .map_err(|_| invalid("X-HIVE-DELETED-AT"))?,
                    )
                });
            }
            "X-HIVE-DELETED-BY" => v.deleted_by = Some((!val.is_empty()).then(|| val.to_owned())),
            "X-HIVE-CREATED-AT" | "X-HIVE-UPDATED-AT" => {
                let ms: i64 = val.parse().map_err(|_| invalid(&name))?;
                let t = Timestamp::from_millisecond(ms).map_err(|_| invalid(&name))?;
                if name == "X-HIVE-CREATED-AT" {
                    v.created_at = Some(t);
                } else {
                    v.updated_at = Some(t);
                }
            }
            _ if name.starts_with(FIELD_PREFIX) => {
                let field = prop_to_field(&name).ok_or_else(|| invalid(&name))?;
                let kind = param(p, "VALUE").unwrap_or_default().to_ascii_uppercase();
                let value = if param(p, "X-HIVE-NULL").is_some() {
                    Value::Null
                } else {
                    match kind.as_str() {
                        "INTEGER" => Value::Int(val.parse().map_err(|_| invalid(&name))?),
                        "BOOLEAN" => Value::Bool(val.eq_ignore_ascii_case("TRUE")),
                        _ => Value::Str(val.to_owned()),
                    }
                };
                v.extra.insert(field, value);
            }
            _ => v.foreign.push(raw_line(p)?),
        }
    }
    for sub in &c.components {
        let block = raw_block(sub)?;
        if sub.name.as_str().eq_ignore_ascii_case("VALARM") {
            let a = Alarm::from_block(block);
            v.alarms.insert(a.key, a.block);
        } else {
            v.foreign.extend(block.lines().map(str::to_owned));
        }
    }
    v.id = uid.ok_or_else(|| invalid("no UID"))?;
    v.start = start.ok_or_else(|| invalid("no DTSTART"))?;
    v.created_at = v.created_at.or(created);
    v.updated_at = v.updated_at.or(modified);
    Ok(v)
}

fn read_exception(
    c: &Component<'_>,
    master: &IcsEvent,
) -> Result<(OccurrenceKey, Override), CalendarError> {
    let mut ov = Override::default();
    let mut key = None;
    let mut start = None;
    let mut end = None;
    for p in &c.properties {
        let name = p.name.as_str().to_ascii_uppercase();
        let val = p.val.as_str();
        match name.as_str() {
            "RECURRENCE-ID" => {
                if param(p, "RANGE").is_some_and(|r| r.eq_ignore_ascii_case("THISANDFUTURE")) {
                    return Err(CalendarError::Unsupported(
                        "RECURRENCE-ID;RANGE=THISANDFUTURE",
                    ));
                }
                key = Some(one_time(p)?);
            }
            "UID" | "DTSTAMP" | "DURATION" => {}
            "SUMMARY" => ov.title = (val != master.title).then(|| val.to_owned()),
            "DESCRIPTION" => ov.description = (val != master.description).then(|| val.to_owned()),
            "LOCATION" => ov.location = (val != master.location).then(|| val.to_owned()),
            "STATUS" => {
                ov.status = EventStatus::from_ical(val).filter(|s| Some(*s) != master.status);
            }
            "DTSTART" => start = Some(one_time(p)?),
            "DTEND" => end = Some(one_time(p)?),
            _ => ov.extra.push(raw_line(p)?),
        }
    }
    for sub in &c.components {
        ov.extra.extend(raw_block(sub)?.lines().map(str::to_owned));
    }
    let rid = key.ok_or_else(|| invalid("RECURRENCE-ID"))?;
    let occ_start = start.unwrap_or_else(|| rid.clone());
    if occ_start != rid {
        ov.start = Some(occ_start.clone());
    }
    if let Some(e) = end
        && natural_end(&master.start, &master.end, &occ_start).as_ref() != Some(&e)
    {
        ov.end = Some(e);
    }
    Ok((OccurrenceKey::of(&rid), ov))
}

// ---- applying -----------------------------------------------------------------------------

/// The fields an `IcsEvent` says, as document fields.
fn target(v: &IcsEvent) -> (BTreeMap<String, Value>, BTreeMap<String, String>) {
    let mut set = BTreeMap::new();
    let mut text = BTreeMap::new();
    set.insert(TITLE.to_owned(), Value::Str(v.title.clone()));
    set.insert(LOCATION.to_owned(), Value::Str(v.location.clone()));
    set.insert(STATUS.to_owned(), status_value(v.status));
    set.insert(START.to_owned(), Value::Str(v.start.to_string()));
    let (end, duration) = match &v.end {
        EventEnd::At(t) => (time_value(Some(t)), Value::Null),
        EventEnd::For(d) => (Value::Null, Value::Str(d.to_string())),
        EventEnd::Open => (Value::Null, Value::Null),
    };
    set.insert(END.to_owned(), end);
    set.insert(DURATION.to_owned(), duration);
    set.insert(RRULE.to_owned(), opt_str(v.rule_text.as_deref()));
    set.insert(ORGANIZER.to_owned(), opt_str(v.organizer.as_deref()));
    set.insert(VTIMEZONE.to_owned(), opt_str(v.vtimezone.as_deref()));
    let foreign = v.foreign.join("\n");
    set.insert(
        ICAL_EXTRA.to_owned(),
        if foreign.is_empty() {
            Value::Null
        } else {
            Value::Str(foreign)
        },
    );
    if let Some(c) = v.calendar_id {
        set.insert(CALENDAR_ID.to_owned(), Value::Str(c.to_string()));
    }
    if let Some(d) = v.deleted_at {
        set.insert(DELETED_AT.to_owned(), d.map_or(Value::Null, ms));
    }
    if let Some(d) = &v.deleted_by {
        set.insert(
            DELETED_BY.to_owned(),
            d.clone().map_or(Value::Null, Value::Str),
        );
    }
    for k in &v.exdates {
        set.insert(format!("{EXDATE}{k}"), Value::Bool(true));
    }
    for k in &v.rdates {
        set.insert(format!("{RDATE}{k}"), Value::Bool(true));
    }
    for (a, l) in &v.attendees {
        set.insert(format!("{ATTENDEE}{a}"), Value::Str(l.clone()));
    }
    for (k, b) in &v.alarms {
        set.insert(format!("{ALARM}{k}"), Value::Str(b.clone()));
    }
    for (k, ov) in &v.overrides {
        let k = k.as_str();
        let mut put = |f: &str, val: Option<String>| {
            if let Some(val) = val {
                set.insert(override_field(k, f), Value::Str(val));
            }
        };
        put(OV_TITLE, ov.title.clone());
        put(OV_LOCATION, ov.location.clone());
        put(OV_START, ov.start.as_ref().map(ToString::to_string));
        put(OV_END, ov.end.as_ref().map(ToString::to_string));
        put(OV_STATUS, ov.status.map(|s| s.as_ical().to_owned()));
        put(
            OV_EXTRA,
            (!ov.extra.is_empty()).then(|| ov.extra.join("\n")),
        );
        if let Some(d) = &ov.description {
            text.insert(override_field(k, OV_DESCRIPTION), d.clone());
        }
    }
    text.insert(DESCRIPTION.to_owned(), v.description.clone());
    (set, text)
}

fn is_family(f: &str) -> bool {
    [EXDATE, RDATE, ATTENDEE, ALARM, OVERRIDE]
        .iter()
        .any(|p| f.starts_with(p))
}

/// Edits that bring the document from `base` to what the iCalendar text says.
fn import_edits(v: &IcsEvent, base: &DocView) -> Vec<Edit> {
    let (set, text) = target(v);
    let mut edits = Vec::new();
    for (f, val) in &set {
        if base.value(f).as_ref() != Some(val) {
            edits.push(Edit::set(f.clone(), val.clone()));
        }
    }
    for (f, t) in &text {
        if base.text(f).as_deref() != Some(t.as_str()) {
            edits.push(Edit::text(f.clone(), t.clone()));
        }
    }
    // Elements the text no longer has: removed.
    for f in base.fields() {
        // A field this version does not know (also under `override/`) came back through
        // `X-HIVE-FIELD-…`; it is not an element the text dropped.
        if is_family(&f)
            && !set.contains_key(&f)
            && !text.contains_key(&f)
            && !v.extra.contains_key(&f)
        {
            let present = base.is_text(&f) || base.value(&f).is_some_and(|x| x != Value::Null);
            if present {
                edits.push(Edit::set(f, Value::Null));
            }
        }
    }
    for (field, value) in &v.extra {
        if base.is_text(field) {
            if let Value::Str(s) = value
                && base.text(field).as_deref() != Some(s.as_str())
            {
                edits.push(Edit::text(field.clone(), s.clone()));
            }
        } else if base.value(field).as_ref() != Some(value) {
            edits.push(Edit::set(field.clone(), value.clone()));
        }
    }
    edits
}

fn check_import(v: &IcsEvent) -> Result<(), CalendarError> {
    check_title(&v.title)?;
    check_location(&v.location)?;
    check_description(&v.description)?;
    check_times(&v.start, &v.end)?;
    for ov in v.overrides.values() {
        if let Some(t) = &ov.title {
            check_title(t)?;
        }
        if let Some(l) = &ov.location {
            check_location(l)?;
        }
        if let Some(d) = &ov.description {
            check_description(d)?;
        }
    }
    Ok(())
}

/// Bring an event from iCalendar into the documents. An existing event gets only the fields
/// that differ from the state named by `X-HIVE-HEADS` (or, without it, from the current
/// state); a new one is created in its `X-HIVE-SPACE`, else `space_if_new`, and in its
/// `X-HIVE-CALENDAR-ID`, else `calendar_if_new`. `None` when nothing changed.
///
/// # Errors
/// Invalid text or times, [`CalendarError::ReadOnly`], sync errors.
pub fn apply_ics<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    ics: &IcsEvent,
    space_if_new: &Space,
    calendar_if_new: DocumentId,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    check_import(ics)?;
    if replica.exists(ics.id)? {
        load_event(replica, ics.id)?;
        let base = if ics.heads.is_empty() {
            replica.view(ics.id)?
        } else {
            replica
                .view_at(ics.id, &ics.heads)
                .or_else(|_| replica.view(ics.id))?
        };
        let edits = import_edits(ics, &base);
        return write(replica, ics.id, edits, at);
    }
    let space = ics.space.clone().unwrap_or_else(|| space_if_new.clone());
    let new = NewEvent {
        id: ics.id,
        space: space.clone(),
        calendar_id: ics.calendar_id.unwrap_or(calendar_if_new),
        title: ics.title.clone(),
        description: ics.description.clone(),
        location: ics.location.clone(),
        start: ics.start.clone(),
        end: ics.end.clone(),
        rule: None,
    };
    let mut edits = full_edits(&new, ics.status, at);
    let (set, text) = target(ics);
    for (f, v) in set {
        if f != CALENDAR_ID {
            edits.push(Edit::set(f, v));
        }
    }
    for (f, t) in text {
        edits.push(Edit::text(f, t));
    }
    edits.push(Edit::set(CREATED_AT, ms(ics.created_at.unwrap_or(at))));
    edits.push(Edit::set(UPDATED_AT, ms(ics.updated_at.unwrap_or(at))));
    for (field, value) in &ics.extra {
        edits.push(Edit::set(field.clone(), value.clone()));
    }
    let schema = ics.schema.unwrap_or(SCHEMA_MAJOR);
    Ok(Some(
        replica.create(&space, KIND_EVENT, schema, ics.id, &edits, at)?,
    ))
}
