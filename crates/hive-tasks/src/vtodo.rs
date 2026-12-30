//! VTODO export and import (RFC 5545). iCalendar is a view, not a sync format.
//!
//! - `UID` is the task id.
//! - Fields iCalendar has no property for go out as `X-HIVE-…`; unknown document fields as
//!   `X-HIVE-FIELD-<NAME>` with `VALUE=TEXT|INTEGER|BOOLEAN`, so a round trip loses nothing.
//! - Status, priority, date of completion, parent, scheduled day and recurrence go out twice: as
//!   the iCalendar property other programs know, and exactly as `X-HIVE-FIELD-…` with the
//!   parameter `X-HIVE-STD=TRUE`. If the property says something else on import, another program
//!   changed it, and it counts. Versions before 0.9 write the field without that parameter.
//! - Other properties of an imported VTODO (`X-APPLE-…`, `CATEGORIES` …) are kept verbatim, and
//!   so is one of those above until someone changes the value here.
//! - A list or a map has no form in iCalendar and stays out, also as an origin: read elsewhere,
//!   such a text makes a task that does not say it came from somewhere. So does a known field in a
//!   form this version cannot read, if older versions refuse a text with it.
//! - The origin goes out as `X-HIVE-FIELD-ORIGIN`, the form v0.7.0 gives the field it does not
//!   know. A mail also goes out as `URL:mid:…` for other programs, unless the task has a `URL`
//!   of its own.
//! - Import changes only fields that differ from the state the export was made from
//!   (`X-HIVE-HEADS`), so an old iCalendar text does not overwrite newer changes of fields it
//!   did not touch. Standard properties (`SUMMARY`, `DESCRIPTION`, `DUE`, `STATUS`) count when
//!   missing (= empty); missing `X-HIVE-…` properties leave their field alone.

use std::collections::{BTreeMap, BTreeSet};

use hive_sync::doc::{DocStore, DocView, Edit, Replica, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal, Space};
use icalendar::parser::{Component, read_calendar, unfold};
use jiff::Timestamp;

use hive_record::ical::{
    FIELD_PREFIX, field_line, field_to_prop, field_value, fold, line, parse_utc, utc,
};

use crate::SCHEMA_MAJOR;
use crate::fields::{
    COMPLETED_AT, CREATED_AT, DELETED_AT, DELETED_BY, DONE, DUE, ICAL_EXTRA, KIND_TASK, LIST_ID,
    NEXT, NOTES, ORIGIN, PARENT_ID, PRIORITY, RRULE, SCHEDULED, SORT_KEY, STATUS, TASK_FIELDS,
    TITLE, TYPE, UNTIL, UPDATED_AT, WAIT_UNTIL,
};
use crate::standard::STANDARDS;
use crate::task::{
    Task, TaskError, data_field, depends_field, due_value, mail_of_url, ms, origin_value,
    read_ical_extra, read_origin, read_task, stage_field, stored_status, stored_value, url_of,
    write,
};
use crate::{Due, Origin, Status};

/// Says that the standard property was written along with the exact field.
const WITH_STANDARD: &str = "X-HIVE-STD";
/// Fields that have their own form on import although they come as `X-HIVE-FIELD-…`.
const EXACT: [&str; 10] = [
    ORIGIN,
    STATUS,
    PRIORITY,
    COMPLETED_AT,
    PARENT_ID,
    TYPE,
    WAIT_UNTIL,
    SCHEDULED,
    UNTIL,
    RRULE,
];

/// A parsed VTODO.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct VTodo {
    /// `UID`.
    pub id: DocumentId,
    /// `SUMMARY` (empty if missing).
    pub title: String,
    /// `DESCRIPTION` (empty if missing).
    pub notes: String,
    /// `DUE`.
    pub due: Option<Due>,
    /// `X-HIVE-FIELD-ORIGIN`, else a `URL` naming a mail (`mid:`). `None` = neither is there,
    /// which leaves the origin alone; `Some(None)` = removed.
    pub origin: Option<Option<Origin>>,
    /// Only a `URL` names the origin.
    origin_is_url: bool,
    /// Finished: done or cancelled.
    pub done: bool,
    /// The status, from `X-HIVE-FIELD-STATUS` and `STATUS` together.
    pub status: Status,
    /// `STATUS` alone says it. It has no word for `waiting`, so on import `NEEDS-ACTION` leaves
    /// a waiting task alone.
    pub status_is_rough: bool,
    /// `X-HIVE-SPACE`.
    pub space: Option<Space>,
    /// `X-HIVE-LIST-ID`.
    pub list_id: Option<DocumentId>,
    /// `X-HIVE-SORT-KEY`.
    pub sort_key: Option<String>,
    /// `X-HIVE-SCHEMA`.
    pub schema: Option<i64>,
    /// `X-HIVE-DELETED-AT` (`Some(None)` = present and empty = not deleted).
    pub deleted_at: Option<Option<Timestamp>>,
    /// `X-HIVE-DELETED-BY`.
    pub deleted_by: Option<Option<String>>,
    /// `X-HIVE-CREATED-AT`, else `CREATED`.
    pub created_at: Option<Timestamp>,
    /// `X-HIVE-UPDATED-AT`, else `LAST-MODIFIED`.
    pub updated_at: Option<Timestamp>,
    /// `X-HIVE-HEADS`: the document state the export was made from.
    pub heads: Vec<ChangeHash>,
    /// `X-HIVE-FIELD-<NAME>`: document fields as they are stored, known ones too if iCalendar has
    /// no property for them or not an exact one.
    pub extra: BTreeMap<String, Value>,
    /// Other properties, as unfolded content lines.
    pub foreign: Vec<String>,
}

/// A document field of an `X-HIVE-FIELD-…` name, unless it is one this crate knows (those
/// have their own properties; only those in [`EXACT`] use this form).
fn prop_to_field(name: &str) -> Option<String> {
    hive_record::ical::prop_to_field(name).filter(|f| has_field_line(f))
}

/// Whether a field may come as `X-HIVE-FIELD-…`.
fn has_field_line(field: &str) -> bool {
    EXACT.contains(&field) || !TASK_FIELDS.contains(&field)
}

/// Export a task as a VCALENDAR with one VTODO.
///
/// A task without an origin says nothing about it, so importing the text elsewhere does not
/// remove one there: see [`apply_vtodo`].
#[must_use]
pub fn to_vtodo(task: &Task) -> String {
    let mut out = String::from(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Hive Mind//hive-tasks//EN\r\nBEGIN:VTODO\r\n",
    );
    out.push_str(&line("UID", &task.id.to_string(), &[]));
    if let Some(t) = task.updated_at.or(task.created_at) {
        out.push_str(&line("DTSTAMP", &utc(t), &[]));
    }
    if let Some(t) = task.created_at {
        out.push_str(&line("CREATED", &utc(t), &[]));
    }
    if let Some(t) = task.updated_at {
        out.push_str(&line("LAST-MODIFIED", &utc(t), &[]));
    }
    out.push_str(&line("SUMMARY", &task.title, &[]));
    if !task.notes.is_empty() {
        out.push_str(&line("DESCRIPTION", &task.notes, &[]));
    }
    if let Some(due) = &task.due {
        let form = due.to_ical();
        out.push_str(&line("DUE", &form.value, &form.params()));
    }
    out.push_str(&line("STATUS", ical_status(&task.status), &[]));
    out.push_str(&line("X-HIVE-SPACE", &task.space.to_string(), &[]));
    if let Some(l) = task.list_id {
        out.push_str(&line("X-HIVE-LIST-ID", &l.to_string(), &[]));
    }
    out.push_str(&line(
        "X-HIVE-SORT-KEY",
        &task.sort_key,
        &[("VALUE", "TEXT")],
    ));
    out.push_str(&line(
        "X-HIVE-SCHEMA",
        &task.schema.to_string(),
        &[("VALUE", "INTEGER")],
    ));
    out.push_str(&line(
        "X-HIVE-DELETED-AT",
        &task
            .deleted_at
            .map(|t| t.as_millisecond().to_string())
            .unwrap_or_default(),
        &[],
    ));
    out.push_str(&line(
        "X-HIVE-DELETED-BY",
        task.deleted_by.as_deref().unwrap_or_default(),
        &[("VALUE", "TEXT")],
    ));
    if let Some(t) = task.created_at {
        out.push_str(&line(
            "X-HIVE-CREATED-AT",
            &t.as_millisecond().to_string(),
            &[("VALUE", "INTEGER")],
        ));
    }
    if let Some(t) = task.updated_at {
        out.push_str(&line(
            "X-HIVE-UPDATED-AT",
            &t.as_millisecond().to_string(),
            &[("VALUE", "INTEGER")],
        ));
    }
    let heads: Vec<String> = task.heads.iter().map(ToString::to_string).collect();
    out.push_str(&line("X-HIVE-HEADS", &heads.join(","), &[]));
    if let Some(origin) = &task.origin {
        out.push_str(&field_line(ORIGIN, &origin_value(Some(origin))));
        let own_url = task.ical_extra.iter().any(|l| url_of(l).is_some());
        if matches!(origin, Origin::Mail(_)) && !own_url {
            out.push_str(&fold(&format!("URL:{}", origin.uri())));
        }
    }
    known_fields(task, &mut out);
    for (field, value) in task.extra.iter().filter(|(f, _)| has_field_line(f)) {
        out.push_str(&field_line(field, value));
    }
    for raw in &task.ical_extra {
        out.push_str(&fold(raw));
    }
    out.push_str("END:VTODO\r\nEND:VCALENDAR\r\n");
    out
}

fn ical_status(status: &Status) -> &'static str {
    match status {
        Status::InProgress => "IN-PROCESS",
        Status::Done => "COMPLETED",
        Status::Cancelled => "CANCELLED",
        Status::Open | Status::Waiting | Status::Unknown(_) => "NEEDS-ACTION",
    }
}

/// The status a `STATUS` of another program stands for.
fn status_of(ical: &str) -> Status {
    Status::KNOWN
        .into_iter()
        .find(|s| ical_status(s).eq_ignore_ascii_case(ical))
        .unwrap_or_default()
}

/// The fields since 0.9: exact, and as the property other programs know where there is one.
fn known_fields(task: &Task, out: &mut String) {
    if task.status != Status::Open {
        let status = Value::Str(task.status.as_str().to_owned());
        out.push_str(&exact_line(STATUS, &status, true));
    }
    let text = |v: Option<String>| v.map(Value::Str);
    let date = |d: &Option<Due>| text(d.as_ref().map(ToString::to_string));
    let fields = [
        (
            PRIORITY,
            text(task.priority.as_ref().map(|p| p.as_str().to_owned())),
        ),
        (COMPLETED_AT, task.completed_at.map(ms)),
        (PARENT_ID, text(task.parent_id.map(|p| p.to_string()))),
        (TYPE, text(task.type_key.as_ref().map(ToString::to_string))),
        (WAIT_UNTIL, date(&task.wait_until)),
        (SCHEDULED, date(&task.scheduled)),
        (UNTIL, date(&task.until)),
        (RRULE, text(task.rrule.clone())),
    ];
    for (field, value) in fields {
        let Some(value) = value else { continue };
        let standard = STANDARDS.iter().find(|s| s.field == field);
        if standard.is_some_and(|s| s.find(&task.ical_extra).is_some()) {
            // It was read from the kept line, and that goes out as it is.
            continue;
        }
        let property = standard.and_then(|s| s.write(&value));
        out.push_str(&exact_line(field, &value, property.is_some()));
        out.push_str(&property.unwrap_or_default());
    }
    let waits_for = task.depends_on.iter().map(|id| depends_field(*id));
    for field in task
        .next
        .then(|| NEXT.to_owned())
        .into_iter()
        .chain(waits_for)
    {
        out.push_str(&field_line(&field, &Value::Bool(true)));
    }
    for (of_type, stage) in &task.stages {
        let stage = Value::Str(stage.to_string());
        out.push_str(&field_line(&stage_field(of_type), &stage));
    }
    for (of_type, data) in &task.data {
        for (field, value) in data {
            out.push_str(&field_line(&data_field(of_type, field), value));
        }
    }
}

fn exact_line(field: &str, value: &Value, with_standard: bool) -> String {
    let (kind, text) = match value {
        Value::Str(s) if with_standard => ("TEXT", s.clone()),
        Value::Int(i) if with_standard => ("INTEGER", i.to_string()),
        _ => return field_line(field, value),
    };
    line(
        &field_to_prop(field),
        &text,
        &[("VALUE", kind), (WITH_STANDARD, "TRUE")],
    )
}

fn find_vtodo<'a>(components: &'a [Component<'a>]) -> Option<&'a Component<'a>> {
    for c in components {
        if c.name.as_str().eq_ignore_ascii_case("VTODO") {
            return Some(c);
        }
        if let Some(found) = find_vtodo(&c.components) {
            return Some(found);
        }
    }
    None
}

fn invalid(what: &str) -> TaskError {
    TaskError::Invalid(what.to_owned())
}

/// Parse an iCalendar text with one VTODO.
///
/// # Errors
/// [`TaskError::Invalid`] when it is not iCalendar, has no VTODO, or the `UID` is not a task id.
#[expect(
    clippy::too_many_lines,
    reason = "one match arm per property keeps the mapping readable"
)]
pub fn from_vtodo(text: &str) -> Result<VTodo, TaskError> {
    let unfolded = unfold(text);
    let calendar = read_calendar(&unfolded).map_err(|_| invalid("not iCalendar"))?;
    let todo = find_vtodo(&calendar.components).ok_or_else(|| invalid("no VTODO"))?;
    let mut v = VTodo {
        id: DocumentId::new(Timestamp::UNIX_EPOCH, [0; 10]),
        title: String::new(),
        notes: String::new(),
        due: None,
        origin: None,
        origin_is_url: false,
        done: false,
        status: Status::Open,
        status_is_rough: true,
        space: None,
        list_id: None,
        sort_key: None,
        schema: None,
        deleted_at: None,
        deleted_by: None,
        created_at: None,
        updated_at: None,
        heads: Vec::new(),
        extra: BTreeMap::new(),
        foreign: Vec::new(),
    };
    let mut uid = None;
    let mut ical = None;
    let mut with_standard = BTreeSet::new();
    let mut created = None;
    let mut modified = None;
    for p in &todo.properties {
        let name = p.name.as_str().to_ascii_uppercase();
        let val = p.val.as_str();
        let param = |key: &str| {
            p.params
                .iter()
                .find(|x| x.key.as_str().eq_ignore_ascii_case(key))
                .and_then(|x| x.val.as_ref().map(|v| v.as_str().to_owned()))
        };
        match name.as_str() {
            "UID" => uid = Some(val.parse().map_err(|_| invalid("UID is not a task id"))?),
            "SUMMARY" => val.clone_into(&mut v.title),
            "DESCRIPTION" => val.clone_into(&mut v.notes),
            "DUE" => {
                let is_date = param("VALUE").is_some_and(|x| x.eq_ignore_ascii_case("DATE"));
                let tzid = param("TZID");
                v.due = Some(
                    Due::from_ical(val, is_date, tzid.as_deref()).map_err(|_| invalid("DUE"))?,
                );
            }
            "STATUS" => ical = Some(val.to_owned()),
            "DTSTAMP" => {}
            "X-HIVE-HEADS" => {
                v.heads = val
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(|s| s.parse().map_err(|_| invalid("X-HIVE-HEADS")))
                    .collect::<Result<_, _>>()?;
            }
            "CREATED" => created = parse_utc(val),
            "LAST-MODIFIED" => modified = parse_utc(val),
            "X-HIVE-SPACE" => v.space = Some(val.parse().map_err(|_| invalid("X-HIVE-SPACE"))?),
            "X-HIVE-LIST-ID" => {
                v.list_id = Some(val.parse().map_err(|_| invalid("X-HIVE-LIST-ID"))?);
            }
            "X-HIVE-SORT-KEY" => v.sort_key = Some(val.to_owned()),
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
            "X-HIVE-DELETED-BY" => {
                v.deleted_by = Some((!val.is_empty()).then(|| val.to_owned()));
            }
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
                if param(WITH_STANDARD).is_some() {
                    with_standard.insert(field.clone());
                }
                let kind = param("VALUE");
                let value = field_value(kind.as_deref(), param("X-HIVE-NULL").is_some(), val)
                    .ok_or_else(|| invalid(&name))?;
                match &value {
                    Value::Null if field == ORIGIN => v.origin = Some(None),
                    Value::Str(s) if field == ORIGIN && Origin::from_uri(s).is_ok() => {
                        v.origin = Some(Origin::from_uri(s).ok());
                    }
                    // Also an origin this version cannot read: kept as it is.
                    _ => {
                        v.extra.insert(field, value);
                    }
                }
            }
            _ => {
                let prop = icalendar::Property::from(p.clone());
                let folded: String =
                    TryInto::<String>::try_into(prop).map_err(|_| invalid(&name))?;
                v.foreign
                    .push(unfold(&folded).trim_end_matches(['\r', '\n']).to_owned());
            }
        }
    }
    v.id = uid.ok_or_else(|| invalid("no UID"))?;
    if v.origin.is_none() && !v.extra.contains_key(ORIGIN) {
        v.origin = v.foreign.iter().find_map(|l| mail_of_url(l)).map(Some);
        v.origin_is_url = v.origin.is_some();
    }
    if let Some(origin @ Some(_)) = &v.origin {
        v.foreign.retain(|l| mail_of_url(l) != *origin);
    }
    settle_status(&mut v, ical.as_deref(), with_standard.contains(STATUS));
    settle_standards(&mut v, &with_standard);
    v.created_at = v.created_at.or(created);
    v.updated_at = v.updated_at.or(modified);
    Ok(v)
}

/// Bring `STATUS` and the exact status together.
fn settle_status(v: &mut VTodo, ical: Option<&str>, with_standard: bool) {
    let ical = ical.unwrap_or("NEEDS-ACTION");
    let exact = match v.extra.get(STATUS) {
        Some(Value::Str(key)) if !key.is_empty() => Status::from_key(key),
        _ => {
            v.status = status_of(ical);
            v.done = v.status.is_terminal();
            return;
        }
    };
    v.extra.remove(STATUS);
    let unchanged = ical_status(&exact).eq_ignore_ascii_case(ical);
    let done = status_of(ical).is_terminal();
    v.status_is_rough = false;
    v.status = if unchanged {
        exact
    } else if with_standard || !matches!(status_of(ical), Status::Open | Status::Done) {
        // Another program changed it.
        status_of(ical)
    } else {
        // A version before 0.9 wrote both: `STATUS` is its `done`.
        Status::of(done, Some(exact.as_str()))
    };
    v.done = v.status.is_terminal();
}

/// For each field with a property of its own decide which of the two counts: the exact field
/// stays in `extra`, or the property stays in `foreign`.
fn settle_standards(v: &mut VTodo, with_standard: &BTreeSet<String>) {
    for standard in &STANDARDS {
        let Some(exact) = v.extra.get(standard.field) else {
            continue;
        };
        let written = with_standard.contains(standard.field);
        let property = standard.find(&v.foreign);
        match property {
            // The program kept our field and took the property out: it removed the value.
            None if written => {
                v.extra.insert(standard.field.to_owned(), Value::Null);
            }
            None => {}
            Some((i, _)) if standard.same(exact, &v.foreign[i]) => {
                v.foreign.remove(i);
            }
            // A value of another form than ours is no answer to the property: keep both.
            Some(_) if standard.write(exact).is_none() && !written && !is_text(exact) => {}
            Some(_) => {
                v.extra.remove(standard.field);
            }
        }
    }
}

fn is_text(value: &Value) -> bool {
    matches!(value, Value::Str(_))
}

fn base_value(base: &DocView, field: &str) -> Option<Value> {
    base.value(field)
}

/// Edits that bring the document from `base` to what the VTODO says.
fn import_edits(v: &VTodo, base: &DocView) -> Vec<Edit> {
    let mut edits = Vec::new();
    let unread = read_task(base).map(|t| t.extra).unwrap_or_default();
    let mut set = |field: &str, value: Value| {
        // What this version cannot read went out as empty, so empty says nothing new.
        let is_empty = value == Value::Null || value.as_str() == Some("");
        let is_new = base_value(base, field).as_ref() != Some(&value);
        if is_new && !(is_empty && unread.contains_key(field)) {
            edits.push(Edit::set(field, value));
        }
    };
    set(TITLE, Value::Str(v.title.clone()));
    set(DUE, due_value(v.due.as_ref()));
    if let Some(l) = v.list_id {
        set(LIST_ID, Value::Str(l.to_string()));
    }
    if let Some(k) = &v.sort_key {
        set(SORT_KEY, Value::Str(k.clone()));
    }
    if let Some(d) = v.deleted_at {
        set(DELETED_AT, d.map_or(Value::Null, ms));
    }
    if let Some(d) = &v.deleted_by {
        set(DELETED_BY, d.clone().map_or(Value::Null, Value::Str));
    }
    // As a long text it is not the origin of the task, but the text says the same.
    let as_text = || Origin::from_uri(&base.text(ORIGIN)?).ok();
    let base_origin = read_origin(base).or_else(as_text);
    // A `URL` that was there before, beside an origin this version cannot read.
    let old_url = read_ical_extra(base, None).into_iter().find(|l| {
        v.origin_is_url && unread.contains_key(ORIGIN) && Some(mail_of_url(l)) == v.origin
    });
    let new_origin = v.origin.as_ref().filter(|origin| match origin {
        Some(_) => **origin != base_origin && old_url.is_none(),
        // Also removes a value this version cannot read.
        None => !matches!(stored_value(base, ORIGIN), None | Some(Value::Null)),
    });
    if let Some(origin) = new_origin {
        edits.push(Edit::set(ORIGIN, origin_value(origin.as_ref())));
    }
    // The `URL` of an origin that goes must go too.
    let shown = match &old_url {
        Some(url) => mail_of_url(url),
        None => base_origin.filter(|_| new_origin.is_none()),
    };
    let kept = read_ical_extra(base, shown.as_ref());
    if v.foreign.join("\n") != kept.join("\n") {
        let lines: Vec<String> = v.foreign.iter().cloned().chain(old_url).collect();
        edits.push(Edit::set(ICAL_EXTRA, Value::Str(lines.join("\n"))));
    }
    status_edits(v, base, &mut edits);
    for standard in &STANDARDS {
        // The property counts now, so our field must not stand in front of it. One that was there
        // before and says the same is no answer to the field.
        let stored = base.value(standard.field);
        let said = |lines: &[String]| standard.find(lines).map(|(_, value)| value);
        let property = said(&v.foreign);
        if !v.extra.contains_key(standard.field)
            && stored.is_some_and(|value| value != Value::Null)
            && property.is_some()
            && property != said(&kept)
        {
            edits.push(Edit::set(standard.field, Value::Null));
        }
    }
    for (field, value) in &v.extra {
        if *value == Value::Null && base.value(field).is_none() && EXACT.contains(&field.as_str()) {
            continue;
        }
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
    if base.text(NOTES).unwrap_or_default() != v.notes {
        edits.push(Edit::text(NOTES, v.notes.clone()));
    }
    edits
}

/// Bring `done` and `status` to what the VTODO says, if that differs from the base.
fn status_edits(v: &VTodo, base: &DocView, edits: &mut Vec<Edit>) {
    let before = stored_status(base);
    let same = if v.status_is_rough {
        ical_status(&before) == ical_status(&v.status)
    } else {
        // As a long text it does not count, but the text says the same.
        before == v.status || base.text(STATUS).as_deref() == Some(v.status.as_str())
    };
    if same {
        return;
    }
    edits.push(Edit::set(DONE, Value::Bool(v.done)));
    // A task nobody gave a status is only ticked off, as before.
    if base.value(STATUS).is_some() || !matches!(v.status, Status::Open | Status::Done) {
        edits.push(Edit::set(STATUS, Value::Str(v.status.as_str().to_owned())));
    }
    let left_over = base.value(COMPLETED_AT).is_some_and(|t| t != Value::Null);
    if v.status != Status::Done && left_over && !v.extra.contains_key(COMPLETED_AT) {
        edits.push(Edit::set(COMPLETED_AT, Value::Null));
    }
}

/// Bring a VTODO into the documents. An existing task gets only the fields that differ from
/// the state named by `X-HIVE-HEADS` (or, without it, from the current state); a new one is
/// created in its `X-HIVE-SPACE`, else in `space_if_new`. `None` when nothing changed.
///
/// The origin is removed only by the line `X-HIVE-FIELD-ORIGIN;X-HIVE-NULL=TRUE:`. A text
/// without that property leaves it alone, also when the `URL` is gone: other programs and
/// older exports leave out what they do not know. [`to_vtodo`] does not write that line.
///
/// Like a sync, an import is not checked against the rules of the task's type: what it breaks
/// [`problems`](crate::problems) shows.
///
/// # Errors
/// [`TaskError::Invalid`] for a new task without `X-HIVE-LIST-ID`, [`TaskError::ReadOnly`],
/// sync errors.
pub fn apply_vtodo<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    vtodo: &VTodo,
    space_if_new: &Space,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    if replica.exists(vtodo.id)? {
        crate::task::load_task(replica, vtodo.id)?;
        let base = if vtodo.heads.is_empty() {
            replica.view(vtodo.id)?
        } else {
            replica
                .view_at(vtodo.id, &vtodo.heads)
                .or_else(|_| replica.view(vtodo.id))?
        };
        let edits = import_edits(vtodo, &base);
        return write(replica, vtodo.id, edits, at);
    }
    let list_id = vtodo
        .list_id
        .ok_or_else(|| TaskError::Invalid("new task without X-HIVE-LIST-ID".into()))?;
    let space = vtodo.space.clone().unwrap_or_else(|| space_if_new.clone());
    let mut edits = vec![
        Edit::set(TITLE, Value::Str(vtodo.title.clone())),
        Edit::text(NOTES, vtodo.notes.clone()),
        Edit::set(LIST_ID, Value::Str(list_id.to_string())),
        Edit::set(
            SORT_KEY,
            Value::Str(vtodo.sort_key.clone().unwrap_or_default()),
        ),
        Edit::set(DUE, due_value(vtodo.due.as_ref())),
        Edit::set(DONE, Value::Bool(vtodo.done)),
        Edit::set(
            DELETED_AT,
            vtodo.deleted_at.flatten().map_or(Value::Null, ms),
        ),
        Edit::set(
            DELETED_BY,
            vtodo
                .deleted_by
                .clone()
                .flatten()
                .map_or(Value::Null, Value::Str),
        ),
        Edit::set(CREATED_AT, ms(vtodo.created_at.unwrap_or(at))),
        Edit::set(UPDATED_AT, ms(vtodo.updated_at.unwrap_or(at))),
    ];
    if !vtodo.foreign.is_empty() {
        edits.push(Edit::set(ICAL_EXTRA, Value::Str(vtodo.foreign.join("\n"))));
    }
    if vtodo.status.as_str() != Status::of(vtodo.done, None).as_str() {
        let status = Value::Str(vtodo.status.as_str().to_owned());
        edits.push(Edit::set(STATUS, status));
    }
    for (field, value) in &vtodo.extra {
        edits.push(Edit::set(field.clone(), value.clone()));
    }
    if let Some(Some(origin)) = &vtodo.origin {
        edits.push(Edit::set(ORIGIN, origin_value(Some(origin))));
    }
    let schema = vtodo.schema.unwrap_or(SCHEMA_MAJOR);
    Ok(Some(
        replica.create(&space, KIND_TASK, schema, vtodo.id, &edits, at)?,
    ))
}
