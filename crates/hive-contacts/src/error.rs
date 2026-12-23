//! Failures.

use hive_sync::doc::SyncError;
use hive_sync::envelope::DocumentId;

use crate::address::AddressError;
use crate::key::InvalidTag;
use crate::vcard::VCardError;

/// Failure of a contacts operation. A model calling a tool gets this enum back, not a text to
/// guess from.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ContactError {
    /// The sync layer failed.
    #[error(transparent)]
    Sync(#[from] SyncError),
    /// The document is not a contact.
    #[error("document {0} is not a contact")]
    WrongKind(DocumentId),
    /// The document has a newer schema major than this version; it can only be shown.
    #[error("document {0} needs a newer app (schema {1})")]
    ReadOnly(DocumentId, i64),
    /// The document does not exist (or is not in the directory).
    #[error("contact {0} not found")]
    NotFound(DocumentId),
    /// An invalid mail address.
    #[error("invalid address: {0}")]
    Address(#[from] AddressError),
    /// An invalid tag.
    #[error(transparent)]
    Tag(#[from] InvalidTag),
    /// A text field contains control or format characters (e.g. NUL, U+202E).
    #[error("{0} contains control or format characters")]
    ControlCharacters(&'static str),
    /// A text field is too long.
    #[error("{0} is too long")]
    TooLong(&'static str),
    /// An entry cannot be merged into itself.
    #[error("a contact cannot be merged into itself")]
    SelfMerge,
    /// Every generation of the address id up to the limit is deleted for good.
    #[error("no free id for this address")]
    NoFreeId,
    /// A vCard text that cannot be read.
    #[error(transparent)]
    VCard(#[from] VCardError),
}

impl From<hive_record::WriteError> for ContactError {
    fn from(e: hive_record::WriteError) -> Self {
        match e {
            hive_record::WriteError::ReadOnly(id, schema) => Self::ReadOnly(id, schema),
            hive_record::WriteError::Sync(e) => Self::Sync(e),
            other => Self::Sync(SyncError::Format(other.to_string())),
        }
    }
}

pub(crate) fn check_line(field: &'static str, s: &str, max: usize) -> Result<(), ContactError> {
    hive_record::text::check_line(s, max).map_err(|p| text_error(field, p))
}

pub(crate) fn check_text(field: &'static str, s: &str, max: usize) -> Result<(), ContactError> {
    hive_record::text::check_text(s, max).map_err(|p| text_error(field, p))
}

fn text_error(field: &'static str, p: hive_record::text::TextProblem) -> ContactError {
    match p {
        hive_record::text::TextProblem::Control => ContactError::ControlCharacters(field),
        hive_record::text::TextProblem::TooLong => ContactError::TooLong(field),
    }
}
