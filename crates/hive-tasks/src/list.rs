//! Task lists: own documents; tasks point to them.

use hive_sync::doc::{DocStore, DocView, Edit, Replica, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal, Space};
use jiff::Timestamp;

use crate::SCHEMA_MAJOR;
use crate::fields::{CREATED_AT, DELETED_AT, DELETED_BY, KIND_LIST, NAME, SORT_KEY, UPDATED_AT};
use crate::setters::setters;
use crate::task::{TaskError, ms, ts, write};

/// A task list.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TaskList {
    /// Id.
    pub id: DocumentId,
    /// Space.
    pub space: Space,
    /// Name.
    pub name: String,
    /// Position among lists.
    pub sort_key: String,
    /// In the trash since.
    pub deleted_at: Option<Timestamp>,
    /// Who deleted it.
    pub deleted_by: Option<String>,
    /// Schema major.
    pub schema: i64,
}

/// Data for a new list.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct NewList {
    /// Id.
    pub id: DocumentId,
    /// Space.
    pub space: Space,
    /// Name.
    pub name: String,
    /// Position.
    pub sort_key: String,
}

/// Changes to a list; `None` leaves a field alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ListPatch {
    /// New name.
    pub name: Option<String>,
    /// New position among lists.
    pub sort_key: Option<String>,
}

impl NewList {
    /// A list with a name.
    #[must_use]
    pub fn new(
        id: DocumentId,
        space: Space,
        name: impl Into<String>,
        sort_key: impl Into<String>,
    ) -> Self {
        Self {
            id,
            space,
            name: name.into(),
            sort_key: sort_key.into(),
        }
    }
}

impl ListPatch {
    setters!(some_text name, some_text sort_key);
}

/// Create a list.
///
/// # Errors
/// Sync errors.
pub fn create_list<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    list: &NewList,
    at: Timestamp,
) -> Result<ChangeHash, TaskError> {
    let edits = [
        Edit::set(NAME, Value::Str(list.name.clone())),
        Edit::set(SORT_KEY, Value::Str(list.sort_key.clone())),
        Edit::set(DELETED_AT, Value::Null),
        Edit::set(DELETED_BY, Value::Null),
        Edit::set(CREATED_AT, ms(at)),
        Edit::set(UPDATED_AT, ms(at)),
    ];
    Ok(replica.create(&list.space, KIND_LIST, SCHEMA_MAJOR, list.id, &edits, at)?)
}

/// Read a list. A field this version does not know or cannot read is not shown; it stays in the
/// document.
///
/// # Errors
/// [`TaskError::WrongKind`], sync errors.
pub fn load_list<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    id: DocumentId,
) -> Result<TaskList, TaskError> {
    read_list(&replica.view(id)?)
}

pub(crate) fn read_list(view: &DocView) -> Result<TaskList, TaskError> {
    let id = view.id();
    let s = |f: &str| view.value(f).and_then(|v| v.as_str().map(str::to_owned));
    if s(hive_sync::doc::KIND_FIELD).as_deref() != Some(KIND_LIST) {
        return Err(TaskError::WrongKind(id, KIND_LIST));
    }
    Ok(TaskList {
        id,
        space: view.space().clone(),
        name: s(NAME).unwrap_or_default(),
        sort_key: s(SORT_KEY).unwrap_or_default(),
        deleted_at: ts(view.value(DELETED_AT)),
        deleted_by: s(DELETED_BY),
        schema: view
            .value(hive_sync::doc::SCHEMA_FIELD)
            .and_then(|v| v.as_int())
            .unwrap_or_default(),
    })
}

/// Rename or reorder a list. `None` when nothing differs.
///
/// # Errors
/// [`TaskError::WrongKind`], [`TaskError::ReadOnly`], sync errors.
pub fn update_list<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    patch: &ListPatch,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    load_list(replica, id)?;
    let mut edits = Vec::new();
    if let Some(n) = &patch.name {
        edits.push(Edit::set(NAME, Value::Str(n.clone())));
    }
    if let Some(k) = &patch.sort_key {
        edits.push(Edit::set(SORT_KEY, Value::Str(k.clone())));
    }
    write(replica, id, edits, at)
}

/// Move a list to the trash (sets `deleted_at`; its tasks are untouched).
///
/// # Errors
/// Sync errors.
pub fn delete_list<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    by: &str,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    load_list(replica, id)?;
    let edits = vec![
        Edit::set(DELETED_AT, ms(at)),
        Edit::set(DELETED_BY, Value::Str(by.to_owned())),
    ];
    write(replica, id, edits, at)
}

/// Take a list out of the trash. `None` when it is not in it. Its tasks are untouched, as in
/// [`delete_list`]: one that was deleted on its own stays in the trash.
///
/// # Errors
/// As [`update_list`].
pub fn restore_list<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    load_list(replica, id)?;
    let edits = vec![
        Edit::set(DELETED_AT, Value::Null),
        Edit::set(DELETED_BY, Value::Null),
    ];
    write(replica, id, edits, at)
}
