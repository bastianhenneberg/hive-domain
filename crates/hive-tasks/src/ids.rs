//! Ids of documents there is one of per space, and what becomes of them when `local` joins one.

use std::collections::BTreeMap;

use hive_record::id::{IdKey, derived_id, keyed_digest};
use hive_sync::doc::{DocView, Edit, KIND_FIELD, Rekey, RekeyError, Value};
use hive_sync::envelope::{DocumentId, Space};

use crate::fields::{KIND_LIST, KIND_SETTINGS, KIND_TASK, KIND_TYPE};
use crate::{Key, TaskError};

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
/// the space, so they meet those of its other devices.
///
/// The first device brings its own key into the space: then all ids stay.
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
        _view: &DocView,
        _moved: &BTreeMap<DocumentId, DocumentId>,
    ) -> Result<Vec<Edit>, RekeyError> {
        // Tasks name their type by key, not by document.
        Ok(Vec::new())
    }
}
