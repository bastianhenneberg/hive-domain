//! Task documents.

use std::collections::BTreeMap;

use hive_sync::doc::{DocStore, DocView, Edit, Replica, SyncError, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal, Space};
use jiff::Timestamp;

use crate::SCHEMA_MAJOR;
use crate::fields::{
    CREATED_AT, DELETED_AT, DELETED_BY, DONE, DUE, ICAL_EXTRA, KIND_TASK, LIST_ID, NOTES, ORIGIN,
    SORT_KEY, TASK_FIELDS, TITLE, UPDATED_AT,
};
use crate::{Due, Origin};

/// Failure of a task operation.
#[derive(Debug, thiserror::Error)]
pub enum TaskError {
    /// The sync layer failed.
    #[error(transparent)]
    Sync(#[from] SyncError),
    /// The document is not of the expected kind.
    #[error("document {0} is not a {1}")]
    WrongKind(DocumentId, &'static str),
    /// The document has a newer schema major than this version; it can only be shown.
    #[error("document {0} needs a newer app (schema {1})")]
    ReadOnly(DocumentId, i64),
    /// Invalid input (e.g. an iCalendar text).
    #[error("invalid: {0}")]
    Invalid(String),
    /// The due date cannot be stored (e.g. an empty zone name), so it could not be read back.
    #[error("invalid due date: {0}")]
    InvalidDue(#[from] hive_time::TimeError),
}

impl From<hive_record::WriteError> for TaskError {
    fn from(e: hive_record::WriteError) -> Self {
        match e {
            hive_record::WriteError::ReadOnly(id, schema) => Self::ReadOnly(id, schema),
            hive_record::WriteError::Sync(e) => Self::Sync(e),
            _ => Self::Invalid(e.to_string()),
        }
    }
}

/// A task as read from its document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    /// Id (= iCalendar `UID`).
    pub id: DocumentId,
    /// Space.
    pub space: Space,
    /// The list it belongs to.
    pub list_id: Option<DocumentId>,
    /// Position within the list (fractional index, compared as text).
    pub sort_key: String,
    /// Title.
    pub title: String,
    /// Notes (merged text).
    pub notes: String,
    /// Due date.
    pub due: Option<Due>,
    /// Where it came from. A stored value that is no valid origin stays in `extra`.
    pub origin: Option<Origin>,
    /// Done.
    pub done: bool,
    /// In the trash since.
    pub deleted_at: Option<Timestamp>,
    /// Who deleted it.
    pub deleted_by: Option<String>,
    /// Schema major of the document.
    pub schema: i64,
    /// Display only.
    pub created_at: Option<Timestamp>,
    /// Display only.
    pub updated_at: Option<Timestamp>,
    /// Fields this version does not know (from a newer app). Never written by this version.
    pub extra: BTreeMap<String, Value>,
    /// iCalendar properties kept from an import (content lines, unfolded).
    pub ical_extra: Vec<String>,
    /// Document heads this was read at (exported as `X-HIVE-HEADS`, so an import can tell
    /// which fields were changed outside).
    pub heads: Vec<ChangeHash>,
}

impl Task {
    /// Whether this version may only show the task (schema major is newer).
    #[must_use]
    pub fn read_only(&self) -> bool {
        self.schema > SCHEMA_MAJOR
    }

    /// Whether it is in the trash.
    #[must_use]
    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }
}

/// Data for a new task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewTask {
    /// Id, created by the caller (`DocumentId::new`).
    pub id: DocumentId,
    /// Space; fixed for the life of the task.
    pub space: Space,
    /// List.
    pub list_id: DocumentId,
    /// Position.
    pub sort_key: String,
    /// Title.
    pub title: String,
    /// Notes.
    pub notes: String,
    /// Due date.
    pub due: Option<Due>,
    /// Where it came from.
    pub origin: Option<Origin>,
}

/// Changes to a task; `None` leaves a field alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskPatch {
    /// New title.
    pub title: Option<String>,
    /// New notes text (merged with concurrent edits).
    pub notes: Option<String>,
    /// New due date; `Some(None)` removes it.
    pub due: Option<Option<Due>>,
    /// New origin; `Some(None)` removes it.
    pub origin: Option<Option<Origin>>,
    /// Done or not.
    pub done: Option<bool>,
    /// Move to another list.
    pub list_id: Option<DocumentId>,
    /// New position.
    pub sort_key: Option<String>,
}

/// Which field a conflict hint is about (only these two get one, decision F3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintField {
    /// Title.
    Title,
    /// Due date.
    Due,
}

/// "Changed on two devices": the shown value and the other version(s) to adopt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictHint {
    /// The field.
    pub field: HintField,
    /// Shown value (document form; for due: [`Due`] text, empty = none).
    pub current: String,
    /// The other value(s), same form. Adopting one is an ordinary [`update_task`].
    pub others: Vec<String>,
}

pub(crate) use hive_record::{ms, ts};

pub(crate) fn due_value(due: Option<&Due>) -> Value {
    due.map_or(Value::Null, |d| Value::Str(d.to_string()))
}

pub(crate) fn origin_value(origin: Option<&Origin>) -> Value {
    origin.map_or(Value::Null, |o| Value::Str(o.uri()))
}

pub(crate) fn read_origin(view: &DocView) -> Option<Origin> {
    Origin::from_uri(view.value(ORIGIN)?.as_str()?).ok()
}

/// The kept iCalendar lines, without the `URL` that only repeats the task's origin: v0.7.0,
/// which does not know the origin, keeps that one here.
pub(crate) fn read_ical_extra(view: &DocView, origin: Option<&Origin>) -> Vec<String> {
    let lines = view.value(ICAL_EXTRA);
    let lines = lines.as_ref().and_then(Value::as_str).unwrap_or_default();
    lines
        .lines()
        .filter(|l| origin.is_none() || mail_of_url(l).as_ref() != origin)
        .map(str::to_owned)
        .collect()
}

/// The value of a content line, if it is a `URL`.
pub(crate) fn url_of(line: &str) -> Option<&str> {
    let (name, _) = line.split_once([':', ';'])?;
    let (_, value) = line.split_once(':')?;
    name.eq_ignore_ascii_case("URL").then_some(value)
}

/// The mail a `URL` line names.
pub(crate) fn mail_of_url(line: &str) -> Option<Origin> {
    Origin::from_uri(url_of(line)?)
        .ok()
        .filter(|o| matches!(o, Origin::Mail(_)))
}

pub(crate) fn read_task(view: &DocView) -> Result<Task, TaskError> {
    let id = view.id();
    if view
        .value(hive_sync::doc::KIND_FIELD)
        .and_then(|v| v.as_str().map(str::to_owned))
        != Some(KIND_TASK.to_owned())
    {
        return Err(TaskError::WrongKind(id, KIND_TASK));
    }
    let str_of = |f: &str| view.value(f).and_then(|v| v.as_str().map(str::to_owned));
    let origin = read_origin(view);
    let unreadable_origin = origin.is_none() && !matches!(view.value(ORIGIN), Some(Value::Null));
    let extra = view
        .fields()
        .into_iter()
        .filter(|f| !TASK_FIELDS.contains(&f.as_str()) || (f == ORIGIN && unreadable_origin))
        .map(|f| {
            let v = view
                .text(&f)
                .map_or_else(|| view.value(&f).unwrap_or(Value::Unsupported), Value::Str);
            (f, v)
        })
        .collect();
    Ok(Task {
        id,
        space: view.space().clone(),
        list_id: str_of(LIST_ID).and_then(|s| s.parse().ok()),
        sort_key: str_of(SORT_KEY).unwrap_or_default(),
        title: str_of(TITLE).unwrap_or_default(),
        notes: view.text(NOTES).unwrap_or_default(),
        due: str_of(DUE).and_then(|s| s.parse().ok()),
        done: view.value(DONE).and_then(|v| v.as_bool()).unwrap_or(false),
        deleted_at: ts(view.value(DELETED_AT)),
        deleted_by: str_of(DELETED_BY),
        schema: view
            .value(hive_sync::doc::SCHEMA_FIELD)
            .and_then(|v| v.as_int())
            .unwrap_or_default(),
        created_at: ts(view.value(CREATED_AT)),
        updated_at: ts(view.value(UPDATED_AT)),
        extra,
        ical_extra: read_ical_extra(view, origin.as_ref()),
        origin,
        heads: view.heads().to_vec(),
    })
}

/// Keep only edits that change something (a conflicted field always counts: setting it
/// resolves the conflict).
/// Apply edits plus `updated_at` if anything changes; refuses read-only documents.
pub(crate) fn write<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    edits: Vec<Edit>,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    Ok(hive_record::write(replica, id, edits, at, SCHEMA_MAJOR)?)
}

/// Create a task.
///
/// # Errors
/// [`TaskError::InvalidDue`], sync errors (e.g. the id exists).
pub fn create_task<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    task: &NewTask,
    at: Timestamp,
) -> Result<ChangeHash, TaskError> {
    if let Some(d) = &task.due {
        d.check()?;
    }
    let mut edits = vec![
        Edit::set(TITLE, Value::Str(task.title.clone())),
        Edit::text(NOTES, task.notes.clone()),
        Edit::set(LIST_ID, Value::Str(task.list_id.to_string())),
        Edit::set(SORT_KEY, Value::Str(task.sort_key.clone())),
        Edit::set(DUE, due_value(task.due.as_ref())),
        Edit::set(DONE, Value::Bool(false)),
        Edit::set(DELETED_AT, Value::Null),
        Edit::set(DELETED_BY, Value::Null),
        Edit::set(CREATED_AT, ms(at)),
        Edit::set(UPDATED_AT, ms(at)),
    ];
    if task.origin.is_some() {
        edits.push(Edit::set(ORIGIN, origin_value(task.origin.as_ref())));
    }
    Ok(replica.create(&task.space, KIND_TASK, SCHEMA_MAJOR, task.id, &edits, at)?)
}

/// Read a task.
///
/// # Errors
/// [`TaskError::WrongKind`], sync errors.
pub fn load_task<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    id: DocumentId,
) -> Result<Task, TaskError> {
    read_task(&replica.view(id)?)
}

/// Change a task. `None` when nothing differs.
///
/// # Errors
/// [`TaskError::ReadOnly`], [`TaskError::InvalidDue`], sync errors.
pub fn update_task<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    patch: &TaskPatch,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    let task = load_task(replica, id)?;
    let mut edits = Vec::new();
    if let Some(t) = &patch.title {
        edits.push(Edit::set(TITLE, Value::Str(t.clone())));
    }
    if let Some(n) = &patch.notes {
        edits.push(Edit::text(NOTES, n.clone()));
    }
    if let Some(d) = &patch.due {
        if let Some(d) = d {
            d.check()?;
        }
        edits.push(Edit::set(DUE, due_value(d.as_ref())));
    }
    if let Some(o) = &patch.origin {
        edits.push(Edit::set(ORIGIN, origin_value(o.as_ref())));
        // Without the `URL` v0.7.0 may have kept for the old origin, or that one would come back.
        if replica.view(id)?.value(ICAL_EXTRA).is_some() {
            edits.push(Edit::set(
                ICAL_EXTRA,
                Value::Str(task.ical_extra.join("\n")),
            ));
        }
    }
    if let Some(d) = patch.done {
        edits.push(Edit::set(DONE, Value::Bool(d)));
    }
    if let Some(l) = patch.list_id {
        edits.push(Edit::set(LIST_ID, Value::Str(l.to_string())));
    }
    if let Some(k) = &patch.sort_key {
        edits.push(Edit::set(SORT_KEY, Value::Str(k.clone())));
    }
    write(replica, id, edits, at)
}

/// Move a task to a list and position. Touches only `list_id` and `sort_key`.
///
/// # Errors
/// As [`update_task`].
pub fn move_task<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    list_id: DocumentId,
    sort_key: &str,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    let patch = TaskPatch {
        list_id: Some(list_id),
        sort_key: Some(sort_key.to_owned()),
        ..TaskPatch::default()
    };
    update_task(replica, id, &patch, at)
}

/// Move a task to the trash: sets `deleted_at` and `deleted_by`. Nothing is removed, so a
/// concurrent edit on another device survives and the task can be restored.
///
/// # Errors
/// As [`update_task`].
pub fn delete_task<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    by: &str,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    load_task(replica, id)?;
    let edits = vec![
        Edit::set(DELETED_AT, ms(at)),
        Edit::set(DELETED_BY, Value::Str(by.to_owned())),
    ];
    write(replica, id, edits, at)
}

/// Take a task out of the trash.
///
/// # Errors
/// As [`update_task`].
pub fn restore_task<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    load_task(replica, id)?;
    let edits = vec![
        Edit::set(DELETED_AT, Value::Null),
        Edit::set(DELETED_BY, Value::Null),
    ];
    write(replica, id, edits, at)
}

fn render(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Unsupported => "?".to_owned(),
    }
}

/// Conflict hints of a task: only title and due date (F3). Everything else resolves silently.
///
/// # Errors
/// [`TaskError::WrongKind`], sync errors.
pub fn conflict_hints<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    id: DocumentId,
) -> Result<Vec<ConflictHint>, TaskError> {
    let view = replica.view(id)?;
    read_task(&view)?;
    let mut hints = Vec::new();
    for (field, name) in [(HintField::Title, TITLE), (HintField::Due, DUE)] {
        let current = view.value(name).as_ref().map(render).unwrap_or_default();
        // Two devices that set the same value are no conflict worth showing.
        let mut others: Vec<String> = view
            .conflicts(name)
            .iter()
            .map(render)
            .filter(|o| *o != current)
            .collect();
        others.dedup();
        if others.is_empty() {
            continue;
        }
        hints.push(ConflictHint {
            field,
            current,
            others,
        });
    }
    Ok(hints)
}
