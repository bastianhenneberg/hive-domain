//! Task documents.

use std::collections::{BTreeMap, BTreeSet};

use hive_sync::doc::{DocStore, DocView, Edit, Replica, SyncError, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal, Space};
use jiff::Timestamp;

use crate::check::check_field;
use crate::fields::{
    COMPLETED_AT, CREATED_AT, DATA_PREFIX, DELETED_AT, DELETED_BY, DEPENDS_PREFIX, DONE, DUE,
    ICAL_EXTRA, KIND_TASK, LIST_ID, NEXT, NOTES, ORIGIN, PARENT_ID, PRIORITY, RRULE, SCHEDULED,
    SORT_KEY, STAGE_PREFIX, STATUS, TASK_FIELDS, TITLE, TYPE, UNTIL, UPDATED_AT, WAIT_UNTIL,
};
use crate::setters::setters;
use crate::standard::{STANDARDS, is_rule, value_or_line};
use crate::types::PLAIN;
use crate::{
    Due, FieldValue, Key, Origin, Priority, Refusal, SCHEMA_MAJOR, Status, TypeError, Types,
    WeightError, problems,
};

/// Failure of a task operation.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TaskError {
    /// The sync layer failed.
    #[error(transparent)]
    Sync(#[from] SyncError),
    /// The document is not of the expected kind.
    #[error("document {0} is not a {1}")]
    WrongKind(DocumentId, &'static str),
    /// The document with the derived id is one of another space: the id key was not that of the
    /// space asked for.
    #[error("document {0} belongs to the space {1}")]
    WrongSpace(DocumentId, Space),
    /// The document has a newer schema major than this version; it can only be shown.
    #[error("document {0} needs a newer app (schema {1})")]
    ReadOnly(DocumentId, i64),
    /// Invalid input (e.g. an iCalendar text).
    #[error("invalid: {0}")]
    Invalid(String),
    /// The due date cannot be stored (e.g. an empty zone name), so it could not be read back.
    #[error("invalid due date: {0}")]
    InvalidDue(#[from] hive_time::TimeError),
    /// The change does not fit the task or its type.
    #[error("refused: {0}")]
    Refused(#[from] Refusal),
    /// The type cannot be saved like this.
    #[error("invalid type: {0}")]
    Type(#[from] TypeError),
    /// The weight cannot be saved.
    #[error("invalid weight: {0}")]
    Weight(#[from] WeightError),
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
#[non_exhaustive]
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
    /// Where it came from. A stored value that is no valid origin, in whatever form, stays in
    /// `extra`: with `origin` there, the task came from somewhere too.
    pub origin: Option<Origin>,
    /// Finished, done or cancelled: what versions before 0.9 know of the status.
    pub done: bool,
    /// Where it stands. When `done` says otherwise, that one counts.
    pub status: Status,
    /// How important it is.
    pub priority: Option<Priority>,
    /// When it was done; only while it is.
    pub completed_at: Option<Timestamp>,
    /// The task it says it is a subtask of; [`shown_parents`](crate::shown_parents) says where
    /// it is shown.
    pub parent_id: Option<DocumentId>,
    /// To do next: a person put it before the others.
    pub next: bool,
    /// The tasks it says it waits for; [`holds`](crate::holds) says which of them hold it up.
    pub depends_on: BTreeSet<DocumentId>,
    /// Its type; `None` is a plain task.
    pub type_key: Option<Key>,
    /// The stage it had in each type it was; see [`Task::stage`].
    pub stages: BTreeMap<Key, Key>,
    /// The values of each type it was, by type and field, as stored. Those of another type than
    /// the current one are kept for the day it is that type again.
    pub data: BTreeMap<Key, BTreeMap<Key, Value>>,
    /// Hidden from the open list until then.
    pub wait_until: Option<Due>,
    /// The day to work on it.
    pub scheduled: Option<Due>,
    /// When it loses its meaning. Nothing deletes it then.
    pub until: Option<Due>,
    /// How it repeats (`RRULE` of iCalendar). Kept and shown; this version makes no further
    /// tasks from it.
    pub rrule: Option<String>,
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
    /// Fields this version does not know, and known ones in a form it cannot read (both from a
    /// newer app). A long text is there as text, a list or a map as [`Value::Unsupported`]. They
    /// stay as they are until a change says something else in their place.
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

    /// The stage of its type it is in. `None` when the status moved on without it: an older app
    /// ticks a task off and knows no stages.
    #[must_use]
    pub fn stage(&self, types: &Types) -> Option<&Key> {
        let of_type = self.type_key.as_ref()?;
        let stage = self.stages.get(of_type)?;
        let def = types.get(of_type)?.stages.get(stage)?;
        (def.status == self.status).then_some(stage)
    }

    /// The value of a field of its type; `None` when it is empty or has another form.
    #[must_use]
    pub fn field(&self, field: &Key, types: &Types) -> Option<FieldValue> {
        let of_type = self.type_key.as_ref()?;
        let kind = types.get(of_type)?.fields.get(field)?.kind.as_ref()?;
        FieldValue::read(kind, self.data.get(of_type)?.get(field)?)
    }
}

/// Data for a new task.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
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
    /// Where it stands.
    pub status: Status,
    /// How important it is.
    pub priority: Option<Priority>,
    /// The task it is a subtask of.
    pub parent_id: Option<DocumentId>,
    /// To do next.
    pub next: bool,
    /// The tasks it waits for.
    pub depends_on: BTreeSet<DocumentId>,
    /// Its type.
    pub type_key: Option<Key>,
    /// The stage of its type; sets the status.
    pub stage: Option<Key>,
    /// The fields of its type.
    pub data: BTreeMap<Key, FieldValue>,
    /// Hidden until then.
    pub wait_until: Option<Due>,
    /// The day to work on it.
    pub scheduled: Option<Due>,
    /// When it loses its meaning.
    pub until: Option<Due>,
    /// How it repeats.
    pub rrule: Option<String>,
}

impl NewTask {
    /// An open plain task with a title and nothing else.
    #[must_use]
    pub fn new(
        id: DocumentId,
        space: Space,
        list_id: DocumentId,
        sort_key: impl Into<String>,
        title: impl Into<String>,
    ) -> Self {
        Self {
            id,
            space,
            list_id,
            sort_key: sort_key.into(),
            title: title.into(),
            notes: String::new(),
            due: None,
            origin: None,
            status: Status::Open,
            priority: None,
            parent_id: None,
            next: false,
            depends_on: BTreeSet::new(),
            type_key: None,
            stage: None,
            data: BTreeMap::new(),
            wait_until: None,
            scheduled: None,
            until: None,
            rrule: None,
        }
    }

    setters!(
        text notes,
        some due: Due,
        some origin: Origin,
        value status: Status,
        some priority: Priority,
        some parent_id: DocumentId,
        value next: bool,
        some type_key: Key,
        some stage: Key,
        some wait_until: Due,
        some scheduled: Due,
        some until: Due,
        some_text rrule,
    );

    /// Let it wait for another task, and for the others named like this. A circle is refused,
    /// also one by way of a finished or trashed task.
    #[must_use]
    pub fn depends_on(mut self, task: DocumentId) -> Self {
        self.depends_on.insert(task);
        self
    }

    /// Fill in one field of its type.
    #[must_use]
    pub fn field(mut self, key: Key, value: FieldValue) -> Self {
        self.data.insert(key, value);
        self
    }

    /// The task before anything of it is set, and the change that sets it.
    fn split(&self, at: Timestamp) -> (Task, TaskPatch) {
        let empty = Task {
            id: self.id,
            space: self.space.clone(),
            list_id: None,
            sort_key: String::new(),
            title: String::new(),
            notes: String::new(),
            due: None,
            origin: None,
            done: false,
            status: Status::Open,
            priority: None,
            completed_at: None,
            parent_id: None,
            next: false,
            depends_on: BTreeSet::new(),
            type_key: None,
            stages: BTreeMap::new(),
            data: BTreeMap::new(),
            wait_until: None,
            scheduled: None,
            until: None,
            rrule: None,
            deleted_at: None,
            deleted_by: None,
            schema: SCHEMA_MAJOR,
            created_at: Some(at),
            updated_at: Some(at),
            extra: BTreeMap::new(),
            ical_extra: Vec::new(),
            heads: Vec::new(),
        };
        let patch = TaskPatch {
            title: Some(self.title.clone()),
            notes: Some(self.notes.clone()),
            due: Some(self.due.clone()),
            origin: self.origin.clone().map(Some),
            done: None,
            // A stage brings its own status.
            status: (self.stage.is_none() || self.status != Status::Open)
                .then(|| self.status.clone()),
            priority: self.priority.clone().map(Some),
            parent_id: self.parent_id.map(Some),
            next: self.next.then_some(true),
            depends_on: self.depends_on.iter().map(|id| (*id, true)).collect(),
            type_key: self.type_key.clone().map(Some),
            stage: self.stage.clone().map(Some),
            data: self
                .data
                .iter()
                .map(|(k, v)| (k.clone(), Some(v.clone())))
                .collect(),
            wait_until: self.wait_until.clone().map(Some),
            scheduled: self.scheduled.clone().map(Some),
            until: self.until.clone().map(Some),
            rrule: self.rrule.clone().map(Some),
            list_id: Some(self.list_id),
            sort_key: Some(self.sort_key.clone()),
        };
        (empty, patch)
    }
}

/// Changes to a task; `None` leaves a field alone, `Some(None)` empties it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TaskPatch {
    /// New title.
    pub title: Option<String>,
    /// New notes text (merged with concurrent edits).
    pub notes: Option<String>,
    /// New due date.
    pub due: Option<Option<Due>>,
    /// New origin.
    pub origin: Option<Option<Origin>>,
    /// Tick it off or open it again, for whoever knows only that. A cancelled task counts as
    /// ticked off. Not together with `status` or `stage`.
    pub done: Option<bool>,
    /// New status. Leaves a stage that stands for another one.
    pub status: Option<Status>,
    /// New priority.
    pub priority: Option<Option<Priority>>,
    /// Put it under another task.
    pub parent_id: Option<Option<DocumentId>>,
    /// To do next or not.
    pub next: Option<bool>,
    /// Tasks it waits for from now on (`true`) or no longer (`false`); the others stay. A circle
    /// is refused, also one by way of a finished or trashed task.
    pub depends_on: BTreeMap<DocumentId, bool>,
    /// New type; `Some(None)` makes it a plain task. What the old type held is kept.
    pub type_key: Option<Option<Key>>,
    /// New stage of its (new) type; sets the status the stage stands for.
    pub stage: Option<Option<Key>>,
    /// New values for fields of its (new) type; `None` clears one.
    pub data: BTreeMap<Key, Option<FieldValue>>,
    /// Hide it until then.
    pub wait_until: Option<Option<Due>>,
    /// New day to work on it.
    pub scheduled: Option<Option<Due>>,
    /// New date of expiry.
    pub until: Option<Option<Due>>,
    /// New recurrence rule.
    pub rrule: Option<Option<String>>,
    /// Move to another list.
    pub list_id: Option<DocumentId>,
    /// New position.
    pub sort_key: Option<String>,
}

impl TaskPatch {
    setters!(
        some_text title,
        some_text notes,
        some due: Option<Due>,
        some origin: Option<Origin>,
        some done: bool,
        some status: Status,
        some priority: Option<Priority>,
        some parent_id: Option<DocumentId>,
        some next: bool,
        some type_key: Option<Key>,
        some stage: Option<Key>,
        some wait_until: Option<Due>,
        some scheduled: Option<Due>,
        some until: Option<Due>,
        some rrule: Option<String>,
        some list_id: DocumentId,
        some_text sort_key,
    );

    /// Let it wait for another task (`true`) or no longer (`false`).
    #[must_use]
    pub fn depends_on(mut self, task: DocumentId, waits: bool) -> Self {
        self.depends_on.insert(task, waits);
        self
    }

    /// Set one field of its (new) type; `None` clears it.
    #[must_use]
    pub fn field(mut self, key: Key, value: Option<FieldValue>) -> Self {
        self.data.insert(key, value);
        self
    }

    /// The task after the change. Refuses what makes no sense whatever the type says.
    fn apply(&self, task: &Task, types: &Types, at: Timestamp) -> Result<Task, TaskError> {
        fn put<T: Clone>(to: &mut T, new: Option<&T>) {
            if let Some(new) = new {
                to.clone_from(new);
            }
        }
        let mut after = task.clone();
        put(&mut after.title, self.title.as_ref());
        put(&mut after.notes, self.notes.as_ref());
        put(&mut after.sort_key, self.sort_key.as_ref());
        if let Some(origin) = &self.origin {
            after.origin.clone_from(origin);
            // Also in place of one this version cannot read.
            after.extra.remove(ORIGIN);
        }
        put(&mut after.parent_id, self.parent_id.as_ref());
        put(&mut after.next, self.next.as_ref());
        for (id, waits) in &self.depends_on {
            if *waits {
                after.depends_on.insert(*id);
            } else {
                after.depends_on.remove(id);
            }
        }
        put(&mut after.priority, self.priority.as_ref());
        put(&mut after.rrule, self.rrule.as_ref());
        for (to, new) in [
            (&mut after.due, &self.due),
            (&mut after.wait_until, &self.wait_until),
            (&mut after.scheduled, &self.scheduled),
            (&mut after.until, &self.until),
        ] {
            if let Some(Some(date)) = new {
                date.check()?;
            }
            put(to, new.as_ref());
        }
        after.list_id = self.list_id.or(after.list_id);
        // Sent back as it was read, it changes nothing.
        if let Some(Some(priority)) = &self.priority
            && !priority.is_known()
            && after.priority != task.priority
        {
            return Err(Refusal::UnknownKey(priority.as_str().to_owned()).into());
        }
        if matches!(&self.rrule, Some(Some(rule)) if !is_rule(rule)) {
            return Err(Refusal::Rule.into());
        }
        if let Some(type_key) = &self.type_key {
            after.type_key = type_key.clone().filter(|k| k.as_str() != PLAIN);
        }
        self.apply_data(&mut after, types)?;
        self.apply_status(&mut after, types, at)?;
        Ok(after)
    }

    fn apply_data(&self, after: &mut Task, types: &Types) -> Result<(), Refusal> {
        let def = after.type_key.as_ref().and_then(|k| types.get(k));
        for (key, value) in &self.data {
            check_field(def, key, value.as_ref())?;
        }
        let Some(of_type) = after.type_key.clone().filter(|_| !self.data.is_empty()) else {
            return Ok(());
        };
        let data = after.data.entry(of_type).or_default();
        for (key, value) in &self.data {
            match value {
                Some(value) => data.insert(key.clone(), value.to_value()),
                None => data.remove(key),
            };
        }
        Ok(())
    }

    fn apply_status(&self, after: &mut Task, types: &Types, at: Timestamp) -> Result<(), Refusal> {
        let def = after.type_key.as_ref().and_then(|k| types.get(k));
        let stage = match &self.stage {
            Some(Some(key)) => Some(
                def.and_then(|d| d.stages.get(key))
                    .filter(|s| !s.removed)
                    .ok_or_else(|| Refusal::NoSuchStage(key.clone()))?,
            ),
            _ => None,
        };
        if self.done.is_some() && (self.status.is_some() || stage.is_some()) {
            return Err(Refusal::TwoStates);
        }
        let status = match (&self.status, stage, self.done) {
            (Some(status), Some(stage), _) if *status != stage.status => {
                return Err(Refusal::TwoStates);
            }
            (Some(status), ..) => status.clone(),
            (None, Some(stage), _) => stage.status.clone(),
            (None, None, Some(true)) if !after.status.is_terminal() => Status::Done,
            (None, None, Some(false)) if after.status.is_terminal() => Status::Open,
            _ => after.status.clone(),
        };
        if status != after.status {
            if !status.is_known() {
                return Err(Refusal::UnknownKey(status.as_str().to_owned()));
            }
            after.completed_at = (status == Status::Done).then_some(at);
            after.done = status.is_terminal();
            after.status = status;
        }
        // The stage the task is in now, or none: one that stands for another status is over.
        let kept = def.and_then(|d| {
            let current = after.stages.get(&d.key)?;
            Some(d.stages.get(current)?.status == after.status)
        });
        if let Some(of_type) = after.type_key.clone() {
            match &self.stage {
                Some(Some(key)) => {
                    after.stages.insert(of_type, key.clone());
                }
                Some(None) => {
                    after.stages.remove(&of_type);
                }
                None if kept == Some(false) => {
                    after.stages.remove(&of_type);
                }
                None => {}
            }
        } else if matches!(self.stage, Some(Some(_))) {
            return Err(Refusal::NoSuchStage(Key::fixed(PLAIN)));
        }
        Ok(())
    }
}

/// Which field a conflict hint is about (only these two get one, decision F3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HintField {
    /// Title.
    Title,
    /// Due date.
    Due,
}

/// "Changed on two devices": the shown value and the other version(s) to adopt.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConflictHint {
    /// The field.
    pub field: HintField,
    /// Shown value (document form; for due: [`Due`] text, empty = none).
    pub current: String,
    /// The other value(s), same form. Adopting one is an ordinary [`update_task`].
    pub others: Vec<String>,
}

pub(crate) use hive_record::{ms, ts};

pub(crate) fn data_field(of_type: &Key, field: &Key) -> String {
    format!("{DATA_PREFIX}{of_type}/{field}")
}

pub(crate) fn depends_field(on: DocumentId) -> String {
    format!("{DEPENDS_PREFIX}{on}")
}

/// The task a `depends/<task id>` field names; `None` for any other field.
pub(crate) fn depends_id(field: &str) -> Option<DocumentId> {
    let id: DocumentId = field.strip_prefix(DEPENDS_PREFIX)?.parse().ok()?;
    // An id written in another way would be a second field for the same task.
    (depends_field(id) == field).then_some(id)
}

/// A yes that is stored; a no is an empty field.
fn yes(holds: bool) -> Value {
    if holds {
        Value::Bool(true)
    } else {
        Value::Null
    }
}

pub(crate) fn stage_field(of_type: &Key) -> String {
    format!("{STAGE_PREFIX}{of_type}")
}

fn text_or_null<T: ToString>(value: Option<T>) -> Value {
    value.map_or(Value::Null, |v| Value::Str(v.to_string()))
}

pub(crate) fn due_value(due: Option<&Due>) -> Value {
    due.map_or(Value::Null, |d| Value::Str(d.to_string()))
}

pub(crate) fn origin_value(origin: Option<&Origin>) -> Value {
    origin.map_or(Value::Null, |o| Value::Str(o.uri()))
}

pub(crate) fn read_origin(view: &DocView) -> Option<Origin> {
    Origin::from_uri(view.value(ORIGIN)?.as_str()?).ok()
}

/// The kept iCalendar lines as stored.
pub(crate) fn stored_lines(view: &DocView) -> Vec<String> {
    let lines = view.value(ICAL_EXTRA);
    let lines = lines.as_ref().and_then(Value::as_str).unwrap_or_default();
    lines.lines().map(str::to_owned).collect()
}

/// The kept iCalendar lines, without those that only repeat a field: older versions, which do
/// not know the field, keep them here. For the origin that is a `URL`.
pub(crate) fn read_ical_extra(view: &DocView, origin: Option<&Origin>) -> Vec<String> {
    let mut lines = stored_lines(view);
    lines.retain(|l| origin.is_none() || mail_of_url(l).as_ref() != origin);
    for standard in &STANDARDS {
        let field = view.value(standard.field);
        if field.is_some_and(|value| standard.write(&value).is_some()) {
            lines.retain(|l| standard.read(l).is_none());
        }
    }
    lines
}

/// Reads fields; what is there in a form this version cannot read goes to `extra`.
struct Reader<'a> {
    view: &'a DocView,
    lines: Vec<String>,
    extra: BTreeMap<String, Value>,
}

impl Reader<'_> {
    fn read<T>(&mut self, field: &str, read: impl FnOnce(&Value) -> Option<T>) -> Option<T> {
        if self.extra.contains_key(field) {
            return None;
        }
        let value = value_or_line(self.view, field, &self.lines)?;
        let result = read(&value);
        if result.is_none() {
            self.extra.insert(field.to_owned(), value);
        }
        result
    }

    fn text<T>(&mut self, field: &str, read: impl FnOnce(&str) -> Option<T>) -> Option<T> {
        self.read(field, |v| read(v.as_str()?))
    }

    fn string(&mut self, field: &str) -> Option<String> {
        self.text(field, |s| Some(s.to_owned()))
    }

    fn date(&mut self, field: &str) -> Option<Due> {
        self.text(field, |s| s.parse().ok())
    }

    fn time(&mut self, field: &str) -> Option<Timestamp> {
        self.read(field, |v| ts(Some(v.clone())))
    }
}

/// The value of a field that is there: a long text as text, a list or a map as
/// [`Value::Unsupported`].
pub(crate) fn any_value(view: &DocView, field: &str) -> Value {
    view.text(field).map_or_else(
        || view.value(field).unwrap_or(Value::Unsupported),
        Value::Str,
    )
}

/// As [`any_value`]; `None` when the field is missing. [`DocView::value`] says so of a long text,
/// a list and a map too.
pub(crate) fn stored_value(view: &DocView, field: &str) -> Option<Value> {
    view.value(field).or_else(|| {
        let is_there = view.fields().iter().any(|f| f == field);
        is_there.then(|| any_value(view, field))
    })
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

/// The status of a task document.
pub(crate) fn stored_status(view: &DocView) -> Status {
    let done = view.value(DONE).and_then(|v| v.as_bool()).unwrap_or(false);
    let status = view.value(STATUS);
    let key = status.as_ref().and_then(Value::as_str);
    Status::of(done, key.filter(|s| !s.is_empty()))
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
    let mut reader = Reader {
        view,
        lines: stored_lines(view),
        extra: BTreeMap::new(),
    };
    let mut next = false;
    let mut depends_on = BTreeSet::new();
    let mut stages = BTreeMap::new();
    let mut data: BTreeMap<Key, BTreeMap<Key, Value>> = BTreeMap::new();
    for field in view.fields() {
        let value = any_value(view, &field);
        if TASK_FIELDS.contains(&field.as_str()) {
            // Only the notes are a long text. The others are read as values below.
            let is_readable = if field == NOTES {
                view.is_text(NOTES) || value == Value::Null
            } else {
                view.value(&field).is_some()
            };
            if !is_readable {
                reader.extra.insert(field, value);
            }
            continue;
        }
        let waits_for = depends_id(&field);
        if field == NEXT || waits_for.is_some() {
            match value {
                Value::Bool(false) | Value::Null => {}
                Value::Bool(true) => {
                    next |= waits_for.is_none();
                    depends_on.extend(waits_for);
                }
                _ => {
                    reader.extra.insert(field, value);
                }
            }
            continue;
        }
        let part = |prefix| field.strip_prefix(prefix);
        if let Some((of_type, key)) = part(DATA_PREFIX).and_then(two_keys) {
            if value != Value::Null {
                data.entry(of_type).or_default().insert(key, value);
            }
        } else if let Some(of_type) = part(STAGE_PREFIX).and_then(|t| Key::new(t).ok())
            && (value == Value::Null || stage_key(&value).is_some())
        {
            stages.extend(stage_key(&value).map(|stage| (of_type, stage)));
        } else {
            reader.extra.insert(field, value);
        }
    }
    let origin = reader.text(ORIGIN, |s| Origin::from_uri(s).ok());
    let filled = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    // For `extra`, should they have another form.
    reader.text(STATUS, filled);
    reader.string(ICAL_EXTRA);
    reader.read(hive_sync::doc::SCHEMA_FIELD, Value::as_int);
    let status = stored_status(view);
    let completed_at = reader.time(COMPLETED_AT);
    let type_key = reader.text(TYPE, |s| Key::new(s).ok());
    Ok(Task {
        id,
        space: view.space().clone(),
        list_id: reader.text(LIST_ID, |s| s.parse().ok()),
        sort_key: reader.string(SORT_KEY).unwrap_or_default(),
        title: reader.string(TITLE).unwrap_or_default(),
        notes: view.text(NOTES).unwrap_or_default(),
        due: reader.date(DUE),
        done: reader.read(DONE, Value::as_bool).unwrap_or(false),
        completed_at: completed_at.filter(|_| status == Status::Done),
        status,
        priority: reader.text(PRIORITY, |s| filled(s).map(|s| Priority::from_key(&s))),
        parent_id: reader.text(PARENT_ID, |s| s.parse().ok()),
        next,
        depends_on,
        type_key: type_key.filter(|k| k.as_str() != PLAIN),
        stages,
        data,
        wait_until: reader.date(WAIT_UNTIL),
        scheduled: reader.date(SCHEDULED),
        until: reader.date(UNTIL),
        rrule: reader.text(RRULE, |s| is_rule(s).then(|| s.to_owned())),
        deleted_at: reader.time(DELETED_AT),
        deleted_by: reader.string(DELETED_BY),
        schema: hive_record::schema_of(view),
        created_at: reader.time(CREATED_AT),
        updated_at: reader.time(UPDATED_AT),
        extra: reader.extra,
        ical_extra: read_ical_extra(view, origin.as_ref()),
        origin,
        heads: view.heads().to_vec(),
    })
}

fn two_keys(path: &str) -> Option<(Key, Key)> {
    let (of_type, field) = path.split_once('/')?;
    Some((Key::new(of_type).ok()?, Key::new(field).ok()?))
}

fn stage_key(value: &Value) -> Option<Key> {
    Key::new(value.as_str()?).ok()
}

/// Apply edits plus `updated_at` if anything changes; refuses read-only documents.
pub(crate) fn write<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    edits: Vec<Edit>,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    Ok(hive_record::write(replica, id, edits, at, SCHEMA_MAJOR)?)
}

/// Collects the edits of a change to a task.
struct Changes<'a> {
    before: &'a Task,
    /// The document `before` was read from; `None` for a new task.
    view: Option<&'a DocView>,
    edits: Vec<Edit>,
}

impl Changes<'_> {
    /// Whether the stored value is not simply the one shown: two devices disagree, or it has a
    /// form this version cannot read. Then also setting the same again says something.
    fn unclear(&self, field: &str) -> bool {
        self.view.is_some_and(|v| !v.conflicts(field).is_empty())
            || self.before.extra.contains_key(field)
    }

    /// Set a field. One that stays empty is not written: missing means the same.
    fn set(&mut self, field: &str, before: &Value, after: Value) {
        if *before != after || self.unclear(field) {
            self.edits.push(Edit::set(field, after));
        }
    }

    /// The three fields that say where a task stands go together: versions before 0.9 know only
    /// `done`.
    fn status(&mut self, after: &Task) {
        if self.before.status == after.status && !self.unclear(DONE) && !self.unclear(STATUS) {
            return;
        }
        self.edits.push(Edit::set(DONE, Value::Bool(after.done)));
        self.edits
            .push(Edit::set(STATUS, text_or_null(Some(after.status.as_str()))));
        let completed_at = after.completed_at.map_or(Value::Null, ms);
        // Also one an older version left behind when it opened the task again.
        let stored = self.view.and_then(|v| stored_value(v, COMPLETED_AT));
        if completed_at != Value::Null
            || stored.is_some_and(|v| v != Value::Null)
            || self.before.completed_at.is_some()
        {
            self.edits.push(Edit::set(COMPLETED_AT, completed_at));
        }
    }

    /// Take out the kept iCalendar lines that say what a field says now.
    fn drop_repeated_lines(&mut self, origin_changed: bool) {
        if self.view.is_none_or(|v| v.value(ICAL_EXTRA).is_none()) {
            return;
        }
        let changed: Vec<_> = STANDARDS
            .iter()
            .filter(|s| {
                self.edits
                    .iter()
                    .any(|e| matches!(e, Edit::Set(field, _) if field == s.field))
            })
            .collect();
        if changed.is_empty() && !origin_changed {
            return;
        }
        let mut lines = self.before.ical_extra.clone();
        lines.retain(|l| changed.iter().all(|s| s.read(l).is_none()));
        self.edits
            .push(Edit::set(ICAL_EXTRA, Value::Str(lines.join("\n"))));
    }
}

/// The edits that take a task from `before` to `after`, for the fields `patch` names.
fn changes(patch: &TaskPatch, before: &Task, after: &Task, view: Option<&DocView>) -> Vec<Edit> {
    let mut c = Changes {
        before,
        view,
        edits: Vec::new(),
    };
    if patch.title.is_some() {
        c.edits
            .push(Edit::set(TITLE, Value::Str(after.title.clone())));
    }
    if patch.notes.is_some() {
        c.edits.push(Edit::text(NOTES, after.notes.clone()));
    }
    if patch.due.is_some() {
        c.edits.push(Edit::set(DUE, due_value(after.due.as_ref())));
    }
    if let Some(list) = patch.list_id {
        c.edits
            .push(Edit::set(LIST_ID, Value::Str(list.to_string())));
    }
    if let Some(key) = &patch.sort_key {
        c.edits.push(Edit::set(SORT_KEY, Value::Str(key.clone())));
    }
    if patch.origin.is_some() {
        c.edits
            .push(Edit::set(ORIGIN, origin_value(after.origin.as_ref())));
    }
    for (touched, field, value) in [
        (
            patch.priority.is_some(),
            PRIORITY,
            priority_value as fn(&Task) -> Value,
        ),
        (patch.parent_id.is_some(), PARENT_ID, |t| {
            text_or_null(t.parent_id)
        }),
        (patch.type_key.is_some(), TYPE, |t| {
            text_or_null(t.type_key.as_ref())
        }),
        (patch.wait_until.is_some(), WAIT_UNTIL, |t| {
            due_value(t.wait_until.as_ref())
        }),
        (patch.scheduled.is_some(), SCHEDULED, |t| {
            due_value(t.scheduled.as_ref())
        }),
        (patch.until.is_some(), UNTIL, |t| {
            due_value(t.until.as_ref())
        }),
        (patch.rrule.is_some(), RRULE, |t| {
            text_or_null(t.rrule.as_ref())
        }),
    ] {
        if touched {
            c.set(field, &value(before), value(after));
        }
    }
    if patch.next.is_some() {
        c.set(NEXT, &yes(before.next), yes(after.next));
    }
    for id in patch.depends_on.keys() {
        let waits = |t: &Task| yes(t.depends_on.contains(id));
        c.set(&depends_field(*id), &waits(before), waits(after));
    }
    if patch.done.is_some() || patch.status.is_some() || patch.stage.is_some() {
        c.status(after);
    }
    if let Some(of_type) = &after.type_key {
        let stage = |t: &Task| text_or_null(t.stages.get(of_type));
        if stage(before) != stage(after) {
            c.set(&stage_field(of_type), &stage(before), stage(after));
        }
        let value = |t: &Task, key| {
            let value = t.data.get(of_type).and_then(|d| d.get(key));
            value.cloned().unwrap_or(Value::Null)
        };
        for key in patch.data.keys() {
            c.set(
                &data_field(of_type, key),
                &value(before, key),
                value(after, key),
            );
        }
    }
    c.drop_repeated_lines(patch.origin.is_some());
    c.edits
}

fn priority_value(task: &Task) -> Value {
    text_or_null(task.priority.as_ref().map(Priority::as_str))
}

/// Refuse a parent the task cannot have: itself, one below it, one of another space. A parent
/// that is not here (yet) is taken at its word.
fn check_parent<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    task: &Task,
    parent: DocumentId,
) -> Result<(), TaskError> {
    let mut seen = BTreeSet::new();
    let mut above = Some(parent);
    while let Some(id) = above {
        if id == task.id {
            return Err(Refusal::Circle.into());
        }
        // A circle of others is none of this task's making.
        if !seen.insert(id) || !replica.exists(id)? {
            break;
        }
        let other = load_task(replica, id)?;
        if other.space != task.space {
            return Err(Refusal::OtherSpace.into());
        }
        above = other.parent_id;
    }
    Ok(())
}

/// Refuse to wait for a task that waits for this one, directly or by way of others, or for one of
/// another space. One that is not here (yet) is taken at its word. A finished or trashed one is
/// followed like any other, because it can come back.
fn check_depends<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    task: &Task,
    added: Vec<DocumentId>,
) -> Result<(), TaskError> {
    for id in &added {
        if *id != task.id && replica.exists(*id)? && load_task(replica, *id)?.space != task.space {
            return Err(Refusal::WaitsElsewhere.into());
        }
    }
    let mut seen = BTreeSet::new();
    let mut ahead = added;
    while let Some(id) = ahead.pop() {
        if id == task.id {
            return Err(Refusal::WaitsForItself.into());
        }
        // A circle of others is none of this task's making.
        if !seen.insert(id) || !replica.exists(id)? {
            continue;
        }
        match load_task(replica, id) {
            Ok(other) => ahead.extend(other.depends_on),
            // Something another task was let wait for before it was here. It waits for nothing.
            Err(TaskError::WrongKind(..)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The task after the change, if everything about the change is allowed.
fn checked<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    task: &Task,
    patch: &TaskPatch,
    types: &Types,
    at: Timestamp,
) -> Result<Task, TaskError> {
    let after = patch.apply(task, types, at)?;
    if let Some(parent) = after.parent_id.filter(|p| Some(*p) != task.parent_id) {
        check_parent(replica, task, parent)?;
    }
    let added = after.depends_on.difference(&task.depends_on);
    check_depends(replica, task, added.copied().collect())?;
    let mut found = problems(&after, types);
    if after.type_key == task.type_key {
        for problem in problems(task, types) {
            found.remove(&problem);
        }
    }
    if found.is_empty() {
        Ok(after)
    } else {
        Err(Refusal::Problems(found).into())
    }
}

/// Create a task. `types` are those in force in its space ([`load_types`](crate::load_types)).
///
/// # Errors
/// [`TaskError::InvalidDue`], [`TaskError::Refused`], sync errors (e.g. the id exists).
pub fn create_task<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    task: &NewTask,
    types: &Types,
    at: Timestamp,
) -> Result<ChangeHash, TaskError> {
    let (empty, patch) = task.split(at);
    let after = checked(replica, &empty, &patch, types, at)?;
    let mut edits = changes(&patch, &empty, &after, None);
    if after.status == Status::Open {
        edits.push(Edit::set(DONE, Value::Bool(false)));
    }
    edits.extend([
        Edit::set(DELETED_AT, Value::Null),
        Edit::set(DELETED_BY, Value::Null),
        Edit::set(CREATED_AT, ms(at)),
        Edit::set(UPDATED_AT, ms(at)),
    ]);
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

/// Change a task. `None` when nothing differs. `types` are those in force in its space.
///
/// Only what the change makes worse is refused: a task that broke the rules of its type before
/// can still be renamed and ticked off.
///
/// # Errors
/// [`TaskError::ReadOnly`], [`TaskError::InvalidDue`], [`TaskError::Refused`], sync errors.
pub fn update_task<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    patch: &TaskPatch,
    types: &Types,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    let view = replica.view(id)?;
    let task = read_task(&view)?;
    if task.read_only() {
        return Err(TaskError::ReadOnly(id, task.schema));
    }
    let after = checked(replica, &task, patch, types, at)?;
    let edits = changes(patch, &task, &after, Some(&view));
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
    // A move touches nothing a type has a rule for.
    update_task(replica, id, &patch, &Types::standard(), at)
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
