//! Event documents: one document per event, a series with all its exceptions included.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use hive_sync::doc::{DocStore, DocView, Edit, Replica, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal, Space};
use hive_time::TimeValue;
use jiff::{Span, Timestamp};

use crate::SCHEMA_MAJOR;
use crate::doc::{check_kind, ms, opt_str, schema_of, str_of, ts, unknown_fields, write};
use crate::error::{CalendarError, text_error};
use crate::fields::{
    ALARM, ATTENDEE, CALENDAR_ID, CREATED_AT, DELETED_AT, DELETED_BY, DESCRIPTION, DURATION, END,
    EVENT_FIELDS, EXDATE, ICAL_EXTRA, KIND_EVENT, LOCATION, ORGANIZER, OV_DESCRIPTION, OV_END,
    OV_EXTRA, OV_LOCATION, OV_START, OV_STATUS, OV_TITLE, OVERRIDE, OVERRIDE_FIELDS, RDATE, RRULE,
    START, STATUS, TITLE, UPDATED_AT, VTIMEZONE, override_field,
};
use crate::key::OccurrenceKey;
use crate::rule::RecurrenceRule;
use hive_record::text::{check_line, check_text};

const LINE_MAX: usize = 500;
const TEXT_MAX: usize = 100_000;

/// Status of an event or one occurrence (`STATUS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EventStatus {
    /// `CONFIRMED`.
    Confirmed,
    /// `TENTATIVE`.
    Tentative,
    /// `CANCELLED`.
    Cancelled,
}

impl EventStatus {
    pub(crate) fn as_ical(self) -> &'static str {
        match self {
            Self::Confirmed => "CONFIRMED",
            Self::Tentative => "TENTATIVE",
            Self::Cancelled => "CANCELLED",
        }
    }

    pub(crate) fn from_ical(s: &str) -> Option<Self> {
        match s.to_ascii_uppercase().as_str() {
            "CONFIRMED" => Some(Self::Confirmed),
            "TENTATIVE" => Some(Self::Tentative),
            "CANCELLED" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// A length as in iCalendar `DURATION` (`PT1H30M`, `P2D`): days and weeks are calendar days,
/// hours and less are exact.
#[derive(Clone, Debug)]
pub struct EventDuration {
    span: Span,
    text: String,
}

impl EventDuration {
    /// The length.
    #[must_use]
    pub fn span(&self) -> Span {
        self.span
    }
}

impl PartialEq for EventDuration {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}
impl Eq for EventDuration {}

impl fmt::Display for EventDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl FromStr for EventDuration {
    type Err = CalendarError;

    /// iCalendar `DURATION` text; negative lengths are refused.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let span: Span = s
            .parse()
            .map_err(|_| CalendarError::Ics(format!("DURATION {s}")))?;
        if span.is_negative() {
            return Err(CalendarError::EndBeforeStart);
        }
        Ok(Self {
            span,
            text: s.to_ascii_uppercase(),
        })
    }
}

/// Where an event ends: `DTEND`, `DURATION`, or neither — never both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventEnd {
    /// `DTEND` (for whole days: the day after the last day, as in iCalendar).
    At(TimeValue),
    /// `DURATION`.
    For(EventDuration),
    /// Neither: a whole day lasts one day, a time is a moment.
    Open,
}

/// The changed fields of one occurrence of a series; `None` = as the series.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Override {
    /// Title.
    pub title: Option<String>,
    /// Description.
    pub description: Option<String>,
    /// Location.
    pub location: Option<String>,
    /// Start (the occurrence was moved).
    pub start: Option<TimeValue>,
    /// End.
    pub end: Option<TimeValue>,
    /// Status (`CANCELLED` from other programs).
    pub status: Option<EventStatus>,
    /// Other properties of the exception, as unfolded content lines.
    pub extra: Vec<String>,
}

/// How an attendee answered (`PARTSTAT`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Participation {
    /// No answer yet.
    NeedsAction,
    /// Accepted.
    Accepted,
    /// Declined.
    Declined,
    /// Maybe.
    Tentative,
    /// Delegated.
    Delegated,
    /// A value this version does not know.
    Other(String),
}

/// An attendee, by mail address. A later link to `hive-contacts` goes through `(space, id)`,
/// not through this crate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attendee {
    /// Mail address, lower case.
    pub address: String,
    /// Display name (`CN`).
    pub name: Option<String>,
    /// Answer.
    pub participation: Participation,
    line: String,
}

/// Split a content line at its first unquoted `:`, and the part before at unquoted `;`.
pub(crate) fn split_line(line: &str) -> Option<(Vec<&str>, &str)> {
    let mut quoted = false;
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                parts.push(line.get(start..i)?);
                start = i + 1;
            }
            ':' if !quoted => {
                parts.push(line.get(start..i)?);
                return Some((parts, line.get(i + 1..)?));
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn param<'a>(params: &[&'a str], key: &str) -> Option<&'a str> {
    params.iter().skip(1).find_map(|p| {
        let (k, v) = p.split_once('=')?;
        k.eq_ignore_ascii_case(key).then(|| v.trim_matches('"'))
    })
}

fn valid_address(a: &str) -> bool {
    let Some((local, domain)) = a.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && !a.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | ':' | ';' | ',')
        })
}

impl Attendee {
    /// A new attendee who has not answered yet.
    ///
    /// # Errors
    /// [`CalendarError::InvalidAddress`]; a name with control characters or `"`.
    pub fn new(address: &str, name: Option<&str>) -> Result<Self, CalendarError> {
        let address = address.trim().to_lowercase();
        if !valid_address(&address) {
            return Err(CalendarError::InvalidAddress);
        }
        let mut line = String::from("ATTENDEE");
        if let Some(n) = name {
            check_line(n, LINE_MAX).map_err(|p| text_error("attendee name", p))?;
            if n.contains('"') {
                return Err(CalendarError::ControlCharacters("attendee name"));
            }
            line.push_str(";CN=\"");
            line.push_str(n);
            line.push('"');
        }
        line.push_str(";PARTSTAT=NEEDS-ACTION;ROLE=REQ-PARTICIPANT:mailto:");
        line.push_str(&address);
        Ok(Self {
            address,
            name: name.map(str::to_owned),
            participation: Participation::NeedsAction,
            line,
        })
    }

    /// The `ATTENDEE` content line (unfolded).
    #[must_use]
    pub fn line(&self) -> &str {
        &self.line
    }

    /// Read an `ATTENDEE` content line (unfolded); `None` if it names no mail address.
    #[must_use]
    pub fn from_line(line: &str) -> Option<Self> {
        let (params, value) = split_line(line)?;
        let address = value
            .get(..7)
            .filter(|p| p.eq_ignore_ascii_case("mailto:"))
            .map_or(value, |_| value.get(7..).unwrap_or_default())
            .trim()
            .to_lowercase();
        if !valid_address(&address) {
            return None;
        }
        let participation = match param(&params, "PARTSTAT").map(str::to_ascii_uppercase) {
            None => Participation::NeedsAction,
            Some(p) => match p.as_str() {
                "NEEDS-ACTION" => Participation::NeedsAction,
                "ACCEPTED" => Participation::Accepted,
                "DECLINED" => Participation::Declined,
                "TENTATIVE" => Participation::Tentative,
                "DELEGATED" => Participation::Delegated,
                _ => Participation::Other(p),
            },
        };
        Some(Self {
            address,
            name: param(&params, "CN").map(str::to_owned),
            participation,
            line: line.to_owned(),
        })
    }
}

/// A reminder (`VALARM`). Kept as written; firing it is the app's business.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alarm {
    /// Key in the document: the alarm's `UID`, else a hash of the block.
    pub key: String,
    /// `BEGIN:VALARM` … `END:VALARM`, unfolded lines joined by `\n`.
    pub block: String,
}

impl Alarm {
    /// An alarm from its block; the key is its `UID` (RFC 9074), else FNV-1a-64 of the block.
    #[must_use]
    pub fn from_block(block: String) -> Self {
        let uid = block.lines().find_map(|l| {
            let (params, value) = split_line(l)?;
            params
                .first()
                .filter(|n| n.eq_ignore_ascii_case("UID"))
                .map(|_| value.to_owned())
        });
        let key = uid
            .filter(|u| !u.is_empty() && !u.contains('/') && !u.chars().any(char::is_control))
            .unwrap_or_else(|| {
                let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                for b in block.bytes() {
                    h ^= u64::from(b);
                    h = h.wrapping_mul(0x0100_0000_01b3);
                }
                format!("{h:016x}")
            });
        Self { key, block }
    }
}

/// An event as read from its document.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Event {
    /// Id (= iCalendar `UID`).
    pub id: DocumentId,
    /// Space.
    pub space: Space,
    /// The calendar it belongs to.
    pub calendar_id: Option<DocumentId>,
    /// Title.
    pub title: String,
    /// Description (merged when edited on two devices).
    pub description: String,
    /// Location.
    pub location: String,
    /// Status.
    pub status: Option<EventStatus>,
    /// Start (`None` only if the document holds no readable start).
    pub start: Option<TimeValue>,
    /// End.
    pub end: EventEnd,
    /// Recurrence rule, if it can be read.
    pub rule: Option<RecurrenceRule>,
    /// The `RRULE` text as stored (also when this version cannot read it).
    pub rule_text: Option<String>,
    /// Cancelled occurrences (`EXDATE`).
    pub exdates: BTreeSet<OccurrenceKey>,
    /// Added occurrences (`RDATE`).
    pub rdates: BTreeSet<OccurrenceKey>,
    /// Changed occurrences (`RECURRENCE-ID`).
    pub overrides: BTreeMap<OccurrenceKey, Override>,
    /// Attendees by address.
    pub attendees: BTreeMap<String, Attendee>,
    /// The `ORGANIZER` content line.
    pub organizer: Option<String>,
    /// Reminders by key.
    pub alarms: BTreeMap<String, Alarm>,
    /// `VTIMEZONE` blocks from an import, kept for export.
    pub vtimezone: Option<String>,
    /// In the trash since.
    pub deleted_at: Option<Timestamp>,
    /// Who moved it to the trash.
    pub deleted_by: Option<String>,
    /// Schema major of the document.
    pub schema: i64,
    /// Created (display only).
    pub created_at: Option<Timestamp>,
    /// Last change (display only).
    pub updated_at: Option<Timestamp>,
    /// Fields this version does not know; never touched.
    pub extra: BTreeMap<String, Value>,
    /// Other iCalendar properties of the event, as unfolded content lines.
    pub ical_extra: Vec<String>,
    /// Document state this was read from (`X-HIVE-HEADS` on export).
    pub heads: Vec<hive_sync::envelope::ChangeHash>,
}

impl Event {
    /// Written by a newer app: show only.
    #[must_use]
    pub fn read_only(&self) -> bool {
        self.schema > SCHEMA_MAJOR
    }
}

/// A new event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewEvent {
    /// Id.
    pub id: DocumentId,
    /// Space.
    pub space: Space,
    /// Calendar.
    pub calendar_id: DocumentId,
    /// Title.
    pub title: String,
    /// Description.
    pub description: String,
    /// Location.
    pub location: String,
    /// Start.
    pub start: TimeValue,
    /// End.
    pub end: EventEnd,
    /// Recurrence.
    pub rule: Option<RecurrenceRule>,
}

/// Changes to a whole event (series); `None` = unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventPatch {
    /// Title.
    pub title: Option<String>,
    /// Description.
    pub description: Option<String>,
    /// Location.
    pub location: Option<String>,
    /// Start.
    pub start: Option<TimeValue>,
    /// End.
    pub end: Option<EventEnd>,
    /// Recurrence (`Some(None)` = no longer repeating).
    pub rule: Option<Option<RecurrenceRule>>,
    /// Status (`Some(None)` = none).
    pub status: Option<Option<EventStatus>>,
}

/// Changes to one occurrence; `None` = unchanged. Setting a value equal to the series is fine:
/// it stays an exception for that field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OccurrencePatch {
    /// Title.
    pub title: Option<String>,
    /// Description.
    pub description: Option<String>,
    /// Location.
    pub location: Option<String>,
    /// Start.
    pub start: Option<TimeValue>,
    /// End.
    pub end: Option<TimeValue>,
    /// Status.
    pub status: Option<EventStatus>,
}

/// Which field a conflict hint is about (decision F3: title, start, end only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HintField {
    /// Title.
    Title,
    /// Start.
    Start,
    /// End (or duration).
    End,
}

/// "Changed on two devices": the value shown, and the other one(s) to take over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictHint {
    /// Field.
    pub field: HintField,
    /// The occurrence, when the conflict is in an exception.
    pub occurrence: Option<OccurrenceKey>,
    /// Shown value (document form; empty = none).
    pub current: String,
    /// The other values.
    pub others: Vec<String>,
}

// ---- reading ------------------------------------------------------------------------------

fn is_known(field: &str) -> bool {
    if EVENT_FIELDS.contains(&field) {
        return true;
    }
    let keyed = |prefix: &str| {
        field
            .strip_prefix(prefix)
            .is_some_and(|k| k.parse::<OccurrenceKey>().is_ok())
    };
    if keyed(EXDATE) || keyed(RDATE) {
        return true;
    }
    if field.strip_prefix(ATTENDEE).is_some_and(|a| !a.is_empty())
        || field.strip_prefix(ALARM).is_some_and(|a| !a.is_empty())
    {
        return true;
    }
    field
        .strip_prefix(OVERRIDE)
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(k, f)| k.parse::<OccurrenceKey>().is_ok() && OVERRIDE_FIELDS.contains(&f))
}

fn set_of(view: &DocView, prefix: &str) -> BTreeSet<OccurrenceKey> {
    view.fields()
        .into_iter()
        .filter(|f| view.value(f) == Some(Value::Bool(true)))
        .filter_map(|f| f.strip_prefix(prefix).and_then(|k| k.parse().ok()))
        .collect()
}

fn read_overrides(view: &DocView) -> BTreeMap<OccurrenceKey, Override> {
    let mut out: BTreeMap<OccurrenceKey, Override> = BTreeMap::new();
    for f in view.fields() {
        let Some((key, field)) = f.strip_prefix(OVERRIDE).and_then(|r| r.split_once('/')) else {
            continue;
        };
        let Ok(key) = key.parse::<OccurrenceKey>() else {
            continue;
        };
        let s = str_of(view, &f);
        let ov = out.entry(key).or_default();
        match field {
            OV_TITLE => ov.title = s,
            OV_LOCATION => ov.location = s,
            OV_DESCRIPTION => ov.description = view.text(&f),
            OV_START => ov.start = s.and_then(|s| s.parse().ok()),
            OV_END => ov.end = s.and_then(|s| s.parse().ok()),
            OV_STATUS => ov.status = s.and_then(|s| EventStatus::from_ical(&s)),
            OV_EXTRA => {
                ov.extra = s
                    .map(|s| s.lines().map(str::to_owned).collect())
                    .unwrap_or_default();
            }
            _ => {}
        }
    }
    out.retain(|_, o| *o != Override::default());
    out
}

pub(crate) fn read_event(view: &DocView) -> Result<Event, CalendarError> {
    check_kind(view, KIND_EVENT)?;
    let s = |f: &str| str_of(view, f);
    let end = match (s(END), s(DURATION)) {
        (Some(e), _) => e.parse().map_or(EventEnd::Open, EventEnd::At),
        (None, Some(d)) => d.parse().map_or(EventEnd::Open, EventEnd::For),
        (None, None) => EventEnd::Open,
    };
    let rule_text = s(RRULE);
    let attendees = view
        .fields()
        .into_iter()
        .filter(|f| f.starts_with(ATTENDEE))
        .filter_map(|f| s(&f).and_then(|l| Attendee::from_line(&l)))
        .map(|a| (a.address.clone(), a))
        .collect();
    let alarms = view
        .fields()
        .into_iter()
        .filter_map(|f| {
            let key = f.strip_prefix(ALARM)?.to_owned();
            let block = s(&f)?;
            Some((key.clone(), Alarm { key, block }))
        })
        .collect();
    Ok(Event {
        id: view.id(),
        space: view.space().clone(),
        calendar_id: s(CALENDAR_ID).and_then(|c| c.parse().ok()),
        title: s(TITLE).unwrap_or_default(),
        description: view.text(DESCRIPTION).unwrap_or_default(),
        location: s(LOCATION).unwrap_or_default(),
        status: s(STATUS).and_then(|v| EventStatus::from_ical(&v)),
        start: s(START).and_then(|v| v.parse().ok()),
        end,
        rule: rule_text.as_deref().and_then(|r| r.parse().ok()),
        rule_text,
        exdates: set_of(view, EXDATE),
        rdates: set_of(view, RDATE),
        overrides: read_overrides(view),
        attendees,
        organizer: s(ORGANIZER),
        alarms,
        vtimezone: s(VTIMEZONE),
        deleted_at: ts(view.value(DELETED_AT)),
        deleted_by: s(DELETED_BY),
        schema: schema_of(view),
        created_at: ts(view.value(CREATED_AT)),
        updated_at: ts(view.value(UPDATED_AT)),
        extra: unknown_fields(view, is_known),
        ical_extra: s(ICAL_EXTRA)
            .map(|x| x.lines().map(str::to_owned).collect())
            .unwrap_or_default(),
        heads: view.heads().to_vec(),
    })
}

/// Read an event.
///
/// # Errors
/// [`CalendarError::WrongKind`], sync errors.
pub fn load_event<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    id: DocumentId,
) -> Result<Event, CalendarError> {
    read_event(&replica.view(id)?)
}

// ---- checks -------------------------------------------------------------------------------

pub(crate) fn check_title(s: &str) -> Result<(), CalendarError> {
    check_line(s, LINE_MAX).map_err(|p| text_error("title", p))
}
pub(crate) fn check_location(s: &str) -> Result<(), CalendarError> {
    check_line(s, LINE_MAX).map_err(|p| text_error("location", p))
}
pub(crate) fn check_description(s: &str) -> Result<(), CalendarError> {
    check_text(s, TEXT_MAX).map_err(|p| text_error("description", p))
}

/// Start and end fit together. Different zones cannot be compared without zone rules; the
/// expansion treats such an end before the start as a moment.
pub(crate) fn check_times(start: &TimeValue, end: &EventEnd) -> Result<(), CalendarError> {
    start.check()?;
    let EventEnd::At(end) = end else {
        return Ok(());
    };
    end.check()?;
    match (start, end) {
        (TimeValue::Date(a), TimeValue::Date(b)) if b <= a => Err(CalendarError::EndBeforeStart),
        (TimeValue::Date(_), TimeValue::Date(_)) => Ok(()),
        (TimeValue::Date(_), _) | (_, TimeValue::Date(_)) => Err(CalendarError::MixedDayAndTime),
        (TimeValue::Floating(a), TimeValue::Floating(b))
        | (TimeValue::Utc(a), TimeValue::Utc(b))
            if b < a =>
        {
            Err(CalendarError::EndBeforeStart)
        }
        (TimeValue::Zoned { local: a, tzid: x }, TimeValue::Zoned { local: b, tzid: y })
            if x == y && b < a =>
        {
            Err(CalendarError::EndBeforeStart)
        }
        _ => Ok(()),
    }
}

fn end_edits(end: &EventEnd) -> [Edit; 2] {
    match end {
        EventEnd::At(t) => [
            Edit::set(END, Value::Str(t.to_string())),
            Edit::set(DURATION, Value::Null),
        ],
        EventEnd::For(d) => [
            Edit::set(END, Value::Null),
            Edit::set(DURATION, Value::Str(d.to_string())),
        ],
        EventEnd::Open => [
            Edit::set(END, Value::Null),
            Edit::set(DURATION, Value::Null),
        ],
    }
}

pub(crate) fn time_value(t: Option<&TimeValue>) -> Value {
    t.map_or(Value::Null, |t| Value::Str(t.to_string()))
}

pub(crate) fn status_value(s: Option<EventStatus>) -> Value {
    s.map_or(Value::Null, |s| Value::Str(s.as_ical().to_owned()))
}

/// Edits that set every field of the event from scratch (creating, importing a new one).
pub(crate) fn full_edits(e: &NewEvent, status: Option<EventStatus>, at: Timestamp) -> Vec<Edit> {
    let mut edits = vec![
        Edit::set(CALENDAR_ID, Value::Str(e.calendar_id.to_string())),
        Edit::set(TITLE, Value::Str(e.title.clone())),
        Edit::text(DESCRIPTION, e.description.clone()),
        Edit::set(LOCATION, Value::Str(e.location.clone())),
        Edit::set(START, Value::Str(e.start.to_string())),
        Edit::set(
            RRULE,
            opt_str(e.rule.as_ref().map(ToString::to_string).as_deref()),
        ),
        Edit::set(STATUS, status_value(status)),
        Edit::set(DELETED_AT, Value::Null),
        Edit::set(DELETED_BY, Value::Null),
        Edit::set(CREATED_AT, ms(at)),
        Edit::set(UPDATED_AT, ms(at)),
    ];
    edits.extend(end_edits(&e.end));
    edits
}

// ---- writing ------------------------------------------------------------------------------

/// Create an event.
///
/// # Errors
/// Invalid input (text, times), sync errors (e.g. the id exists).
pub fn create_event<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    event: &NewEvent,
    at: Timestamp,
) -> Result<ChangeHash, CalendarError> {
    check_title(&event.title)?;
    check_location(&event.location)?;
    check_description(&event.description)?;
    check_times(&event.start, &event.end)?;
    let edits = full_edits(event, None, at);
    Ok(replica.create(&event.space, KIND_EVENT, SCHEMA_MAJOR, event.id, &edits, at)?)
}

/// Change the whole event (the series). Only fields that differ become changes.
///
/// # Errors
/// Invalid input, [`CalendarError::ReadOnly`], sync errors.
pub fn update_event<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    patch: &EventPatch,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    let current = load_event(replica, id)?;
    let mut edits = Vec::new();
    if let Some(t) = &patch.title {
        check_title(t)?;
        edits.push(Edit::set(TITLE, Value::Str(t.clone())));
    }
    if let Some(d) = &patch.description {
        check_description(d)?;
        edits.push(Edit::text(DESCRIPTION, d.clone()));
    }
    if let Some(l) = &patch.location {
        check_location(l)?;
        edits.push(Edit::set(LOCATION, Value::Str(l.clone())));
    }
    if patch.start.is_some() || patch.end.is_some() {
        let start = patch
            .start
            .clone()
            .or(current.start)
            .ok_or(CalendarError::Ics("event without start".into()))?;
        let end = patch.end.clone().unwrap_or(current.end);
        check_times(&start, &end)?;
        if patch.start.is_some() {
            edits.push(Edit::set(START, Value::Str(start.to_string())));
        }
        if let Some(e) = &patch.end {
            edits.extend(end_edits(e));
        }
    }
    if let Some(r) = &patch.rule {
        edits.push(Edit::set(
            RRULE,
            opt_str(r.as_ref().map(ToString::to_string).as_deref()),
        ));
    }
    if let Some(s) = patch.status {
        edits.push(Edit::set(STATUS, status_value(s)));
    }
    write(replica, id, edits, at)
}

/// Put the event into another calendar. Touches only `calendar_id`.
///
/// # Errors
/// As [`update_event`].
pub fn move_event<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    calendar_id: DocumentId,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    load_event(replica, id)?;
    let edits = vec![Edit::set(CALENDAR_ID, Value::Str(calendar_id.to_string()))];
    write(replica, id, edits, at)
}

/// Change one occurrence of a series. Each field is its own key, so a change to the series
/// on another device still reaches the fields this occurrence does not change.
///
/// # Errors
/// As [`update_event`].
pub fn update_occurrence<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    key: &OccurrenceKey,
    patch: &OccurrencePatch,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    load_event(replica, id)?;
    let k = key.as_str();
    let mut edits = Vec::new();
    if let Some(t) = &patch.title {
        check_title(t)?;
        edits.push(Edit::set(
            override_field(k, OV_TITLE),
            Value::Str(t.clone()),
        ));
    }
    if let Some(d) = &patch.description {
        check_description(d)?;
        edits.push(Edit::text(override_field(k, OV_DESCRIPTION), d.clone()));
    }
    if let Some(l) = &patch.location {
        check_location(l)?;
        edits.push(Edit::set(
            override_field(k, OV_LOCATION),
            Value::Str(l.clone()),
        ));
    }
    if let Some(s) = &patch.start {
        let end = patch.end.clone().map_or(EventEnd::Open, EventEnd::At);
        check_times(s, &end)?;
        edits.push(Edit::set(
            override_field(k, OV_START),
            Value::Str(s.to_string()),
        ));
    }
    if let Some(e) = &patch.end {
        e.check()?;
        edits.push(Edit::set(
            override_field(k, OV_END),
            Value::Str(e.to_string()),
        ));
    }
    if let Some(s) = patch.status {
        edits.push(Edit::set(
            override_field(k, OV_STATUS),
            status_value(Some(s)),
        ));
    }
    write(replica, id, edits, at)
}

/// Cancel one occurrence (`EXDATE`). Its own key: two devices cancelling two occurrences
/// keep both.
///
/// # Errors
/// As [`update_event`].
pub fn cancel_occurrence<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    key: &OccurrenceKey,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    load_event(replica, id)?;
    let edits = vec![Edit::set(format!("{EXDATE}{key}"), Value::Bool(true))];
    write(replica, id, edits, at)
}

/// Undo [`cancel_occurrence`].
///
/// # Errors
/// As [`update_event`].
pub fn reinstate_occurrence<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    key: &OccurrenceKey,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    load_event(replica, id)?;
    let edits = vec![Edit::set(format!("{EXDATE}{key}"), Value::Null)];
    write(replica, id, edits, at)
}

/// Add or replace an attendee (by address).
///
/// # Errors
/// As [`update_event`].
pub fn set_attendee<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    attendee: &Attendee,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    load_event(replica, id)?;
    let edits = vec![Edit::set(
        format!("{ATTENDEE}{}", attendee.address),
        Value::Str(attendee.line.clone()),
    )];
    write(replica, id, edits, at)
}

/// Remove an attendee.
///
/// # Errors
/// As [`update_event`].
pub fn remove_attendee<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    address: &str,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    load_event(replica, id)?;
    let edits = vec![Edit::set(
        format!("{ATTENDEE}{}", address.trim().to_lowercase()),
        Value::Null,
    )];
    write(replica, id, edits, at)
}

/// Move an event (a series with all its exceptions) to the trash. Nothing is removed: an edit
/// of one occurrence on another device survives, and restoring shows it.
///
/// # Errors
/// As [`update_event`].
pub fn delete_event<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    by: &str,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    load_event(replica, id)?;
    let edits = vec![
        Edit::set(DELETED_AT, ms(at)),
        Edit::set(DELETED_BY, Value::Str(by.to_owned())),
    ];
    write(replica, id, edits, at)
}

/// Take an event out of the trash.
///
/// # Errors
/// As [`update_event`].
pub fn restore_event<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    load_event(replica, id)?;
    let edits = vec![
        Edit::set(DELETED_AT, Value::Null),
        Edit::set(DELETED_BY, Value::Null),
    ];
    write(replica, id, edits, at)
}

fn shown(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        Value::Null => String::new(),
        other => format!("{other:?}"),
    }
}

/// Fields of the event that were changed on two devices at once and that the person should
/// see (title, start, end — also per occurrence). All other fields resolve silently.
///
/// # Errors
/// [`CalendarError::WrongKind`], sync errors.
pub fn conflict_hints<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    id: DocumentId,
) -> Result<Vec<ConflictHint>, CalendarError> {
    let view = replica.view(id)?;
    check_kind(&view, KIND_EVENT)?;
    let mut fields: Vec<(String, HintField, Option<OccurrenceKey>)> = vec![
        (TITLE.into(), HintField::Title, None),
        (START.into(), HintField::Start, None),
        (END.into(), HintField::End, None),
        (DURATION.into(), HintField::End, None),
    ];
    for f in view.fields() {
        let Some((key, field)) = f.strip_prefix(OVERRIDE).and_then(|r| r.split_once('/')) else {
            continue;
        };
        let Ok(key) = key.parse::<OccurrenceKey>() else {
            continue;
        };
        let hint = match field {
            OV_TITLE => HintField::Title,
            OV_START => HintField::Start,
            OV_END => HintField::End,
            _ => continue,
        };
        fields.push((f.clone(), hint, Some(key)));
    }
    let mut out = Vec::new();
    for (name, field, occurrence) in fields {
        let current = view.value(&name).unwrap_or(Value::Null);
        let others: Vec<String> = view
            .conflicts(&name)
            .iter()
            .filter(|v| **v != current)
            .map(shown)
            .collect();
        if !others.is_empty() {
            out.push(ConflictHint {
                field,
                occurrence,
                current: shown(&current),
                others,
            });
        }
    }
    Ok(out)
}
