//! Ids of documents there is one of per space, and what becomes of them when `local` joins one.

use std::collections::BTreeMap;

use hive_record::id::{IdKey, derived_id, keyed_digest};
use hive_sync::doc::{DocView, Edit, KIND_FIELD, Rekey, RekeyError, Value};
use hive_sync::envelope::{DocumentId, Space};

use crate::fields::{
    DATA_PREFIX, KIND_LIST, KIND_SETTINGS, KIND_TASK, KIND_TYPE, LIST_ID, ORIGIN, PARENT_ID,
};
use crate::origin::UNLINKED_SCHEME;
use crate::task::{any_value, depends_field, depends_id};
use crate::{Key, Origin, SCHEMA_MAJOR, TaskError};

const TYPE_CONTEXT: &[u8] = b"hive-tasks/type/v1";
const SETTINGS_CONTEXT: &[u8] = b"hive-tasks/settings/v1";

/// The id of the document of a type in the space `id_key` belongs to: from its key, so two
/// devices that make the same type offline make the same document.
#[must_use]
pub fn type_id(id_key: &IdKey, key: &Key) -> DocumentId {
    derived_id(&keyed_digest(TYPE_CONTEXT, id_key, &[], key.as_str()))
}

/// The id of the settings document of the space `id_key` belongs to: always the same, so two
/// devices that change settings offline change the same document.
#[must_use]
pub fn settings_id(id_key: &IdKey) -> DocumentId {
    derived_id(&keyed_digest(SETTINGS_CONTEXT, id_key, &[], ""))
}

/// A store finds documents by id alone. One found under a derived id is only the right one if it
/// is of the space that was asked for.
pub(crate) fn check_space(view: &DocView, space: &Space) -> Result<(), TaskError> {
    if view.space() == space {
        Ok(())
    } else {
        Err(TaskError::WrongSpace(view.id(), view.space().clone()))
    }
}

/// This crate's part in [`Replica::adopt_local`](hive_sync::doc::Replica::adopt_local). Tasks and
/// lists have random ids and keep them. Types and settings get the id they have under the key of
/// the space, so they meet those of its other devices. What a task refers to as
/// `<scheme>:<document id>`, in a field of its type or as its origin, is followed when that
/// document gets another id, also one of another module (`contact:…`). So are its list, its
/// parent and the tasks it waits for.
///
/// The first device brings its own key into the space: then all ids stay. That key is the space's
/// from then on. Whoever goes on using `local` needs a new one there, see [`IdKey`].
#[derive(Clone, Copy, Debug)]
pub struct TaskRekey<'a> {
    space: &'a IdKey,
}

impl<'a> TaskRekey<'a> {
    /// To the key of the space the records join.
    #[must_use]
    pub fn new(space: &'a IdKey) -> Self {
        Self { space }
    }
}

impl Rekey for TaskRekey<'_> {
    fn kinds(&self) -> &[&str] {
        &[KIND_TASK, KIND_LIST, KIND_TYPE, KIND_SETTINGS]
    }

    fn new_id(&self, view: &DocView) -> Result<Option<DocumentId>, RekeyError> {
        let text = |field| {
            view.value(field)
                .as_ref()
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        Ok(match text(KIND_FIELD).as_deref() {
            Some(KIND_SETTINGS) => Some(settings_id(self.space)),
            // Without a valid key it is no type for anybody; it comes along as it is.
            Some(KIND_TYPE) => text(crate::types::KEY)
                .and_then(|key| Key::new(&key).ok())
                .map(|key| type_id(self.space, &key)),
            _ => None,
        })
    }

    fn rewrite(
        &self,
        view: &DocView,
        moved: &BTreeMap<DocumentId, DocumentId>,
    ) -> Result<Vec<Edit>, RekeyError> {
        // Types, lists and settings refer to no document, and a task names its type by key.
        // Whatever field of a task holds the id of a document belongs here.
        if view.value(KIND_FIELD).as_ref().and_then(Value::as_str) != Some(KIND_TASK) {
            return Ok(Vec::new());
        }
        let mut edits = Vec::new();
        let mut arrivals = Vec::new();
        for field in view.fields() {
            let value = any_value(view, &field);
            if value == Value::Null {
                continue;
            }
            if let Some(new) = depends_id(&field).and_then(|id| moved.get(&id)) {
                // What cannot be written under the new name stays under the old one.
                if value != Value::Unsupported && !view.is_text(&field) {
                    arrivals.push(Edit::set(depends_field(*new), value));
                    edits.push(Edit::set(field, Value::Null));
                }
                continue;
            }
            let to = if field == ORIGIN || field.starts_with(DATA_PREFIX) {
                value.as_str().and_then(|uri| followed(uri, moved))
            } else if field == LIST_ID || field == PARENT_ID {
                let id = value.as_str().and_then(|s| s.parse().ok());
                id.and_then(|id| moved.get(&id)).map(ToString::to_string)
            } else {
                None
            };
            edits.extend(to.map(|to| {
                if view.is_text(&field) {
                    Edit::text(field, to)
                } else {
                    Edit::set(field, Value::Str(to))
                }
            }));
        }
        // After every field that empties: a new id can be the old one of another task.
        edits.extend(arrivals);
        let schema = hive_record::schema_of(view);
        if !edits.is_empty() && schema > SCHEMA_MAJOR {
            return Err(RekeyError::new(TaskError::ReadOnly(view.id(), schema)));
        }
        Ok(edits)
    }
}

/// The reference with the new id of the document it names; `None` when that did not move. A mail
/// is no document, in none of its forms and whatever its Message-ID looks like.
fn followed(uri: &str, moved: &BTreeMap<DocumentId, DocumentId>) -> Option<String> {
    let Ok(Origin::Other(_)) = Origin::from_uri(uri) else {
        return None;
    };
    let (scheme, id) = uri.split_once(':')?;
    if scheme.eq_ignore_ascii_case(UNLINKED_SCHEME) {
        return None;
    }
    let new = moved.get(&id.parse().ok()?)?;
    Some(format!("{scheme}:{new}"))
}
