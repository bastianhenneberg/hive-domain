//! Shared document helpers for calendars and events.

use std::collections::BTreeMap;

use hive_sync::doc::{DocStore, DocView, Edit, Replica, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal};
use jiff::Timestamp;

use crate::SCHEMA_MAJOR;
use crate::error::CalendarError;
use crate::fields::UPDATED_AT;

pub(crate) fn ms(t: Timestamp) -> Value {
    Value::Int(t.as_millisecond())
}

pub(crate) fn ts(v: Option<Value>) -> Option<Timestamp> {
    v.and_then(|v| v.as_int())
        .and_then(|i| Timestamp::from_millisecond(i).ok())
}

pub(crate) fn str_of(view: &DocView, f: &str) -> Option<String> {
    view.value(f).and_then(|v| v.as_str().map(str::to_owned))
}

pub(crate) fn opt_str(s: Option<&str>) -> Value {
    s.map_or(Value::Null, |s| Value::Str(s.to_owned()))
}

pub(crate) fn schema_of(view: &DocView) -> i64 {
    view.value(hive_sync::doc::SCHEMA_FIELD)
        .and_then(|v| v.as_int())
        .unwrap_or_default()
}

pub(crate) fn check_kind(view: &DocView, kind: &'static str) -> Result<(), CalendarError> {
    if str_of(view, hive_sync::doc::KIND_FIELD).as_deref() == Some(kind) {
        Ok(())
    } else {
        Err(CalendarError::WrongKind(view.id(), kind))
    }
}

/// Fields this version does not know, as they are (text fields as `Str`).
pub(crate) fn unknown_fields(
    view: &DocView,
    known: impl Fn(&str) -> bool,
) -> BTreeMap<String, Value> {
    view.fields()
        .into_iter()
        .filter(|f| !known(f))
        .map(|f| {
            let v = view
                .text(&f)
                .map_or_else(|| view.value(&f).unwrap_or(Value::Unsupported), Value::Str);
            (f, v)
        })
        .collect()
}

/// Keep only edits that change something (a conflicted field always counts: setting it
/// resolves the conflict).
pub(crate) fn effective(view: &DocView, edits: Vec<Edit>) -> Vec<Edit> {
    edits
        .into_iter()
        .filter(|e| match e {
            Edit::Set(f, v) => view.value(f).as_ref() != Some(v) || !view.conflicts(f).is_empty(),
            Edit::Text(f, t) => view.text(f).as_deref() != Some(t.as_str()),
        })
        .collect()
}

/// Apply edits plus `updated_at` if anything changes; refuses read-only documents.
pub(crate) fn write<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    edits: Vec<Edit>,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    let view = replica.view(id)?;
    let schema = schema_of(&view);
    if schema > SCHEMA_MAJOR {
        return Err(CalendarError::ReadOnly(id, schema));
    }
    let mut edits = effective(&view, edits);
    if edits.is_empty() {
        return Ok(None);
    }
    edits.push(Edit::set(UPDATED_AT, ms(at)));
    Ok(replica.edit(id, &edits, at)?)
}
