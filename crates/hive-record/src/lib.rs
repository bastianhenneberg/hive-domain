//! Helpers every record module (tasks, calendar …) shares. Not the register: no list of
//! modules, no rows. Only what would otherwise be copied.
//!
//! - [`write()`]: apply edits to one document, skipping what does not change, refusing documents
//!   of a newer schema major, stamping [`UPDATED_AT`].
//! - [`ms`]/[`ts`]: timestamps as milliseconds in the document.
//! - [`ical`]: content lines and the lossless `X-HIVE-FIELD-<NAME>` property names.
//! - [`id`]: ids derived with a key of the space.
//! - [`text`]: checks on typed text (no control or format characters, length).
//! - `tools` (feature `tools`): what every module's tools share, so each module defines its
//!   tools once (decision 13).

pub mod ical;
pub mod id;
pub mod text;
#[cfg(feature = "tools")]
pub mod tools;

use hive_sync::doc::{DocStore, DocView, Edit, Replica, SCHEMA_FIELD, SyncError, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal};
use jiff::Timestamp;

/// Field every record carries: when it last changed (ms since the epoch).
pub const UPDATED_AT: &str = "updated_at";

/// Why [`write()`] did not write.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum WriteError {
    /// The sync layer failed.
    #[error(transparent)]
    Sync(#[from] SyncError),
    /// The document has a newer schema major than the module; it can only be shown.
    #[error("document {0} needs a newer app (schema {1})")]
    ReadOnly(DocumentId, i64),
}

/// A timestamp as stored: milliseconds since the epoch.
#[must_use]
pub fn ms(t: Timestamp) -> Value {
    Value::Int(t.as_millisecond())
}

/// A stored timestamp; `None` when missing or not a timestamp.
#[must_use]
pub fn ts(v: Option<Value>) -> Option<Timestamp> {
    v.and_then(|v| v.as_int())
        .and_then(|i| Timestamp::from_millisecond(i).ok())
}

/// The schema major of a document (0 when missing).
#[must_use]
pub fn schema_of(view: &DocView) -> i64 {
    view.value(SCHEMA_FIELD)
        .and_then(|v| v.as_int())
        .unwrap_or_default()
}

/// The edits that change something: a different value, a field in conflict (writing resolves
/// it), or different text.
#[must_use]
pub fn effective(view: &DocView, edits: Vec<Edit>) -> Vec<Edit> {
    edits
        .into_iter()
        .filter(|e| match e {
            Edit::Set(f, v) => view.value(f).as_ref() != Some(v) || !view.conflicts(f).is_empty(),
            Edit::Text(f, t) => view.text(f).as_deref() != Some(t.as_str()),
        })
        .collect()
}

/// Apply the edits that change something, plus [`UPDATED_AT`]. `None` when nothing changes.
///
/// # Errors
/// [`WriteError::ReadOnly`] when the document's schema major is above `schema_major`;
/// sync errors.
pub fn write<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    edits: Vec<Edit>,
    at: Timestamp,
    schema_major: i64,
) -> Result<Option<ChangeHash>, WriteError> {
    let view = replica.view(id)?;
    let schema = schema_of(&view);
    if schema > schema_major {
        return Err(WriteError::ReadOnly(id, schema));
    }
    let mut edits = effective(&view, edits);
    if edits.is_empty() {
        return Ok(None);
    }
    edits.push(Edit::set(UPDATED_AT, ms(at)));
    Ok(replica.edit(id, &edits, at)?)
}
