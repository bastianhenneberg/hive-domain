//! Errors of calendar and event operations.

use hive_sync::doc::SyncError;
use hive_sync::envelope::DocumentId;

use crate::rule::RuleError;

/// Failure of a calendar or event operation.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CalendarError {
    /// The sync layer failed.
    #[error(transparent)]
    Sync(#[from] SyncError),
    /// The document is not of the expected kind.
    #[error("document {0} is not a {1}")]
    WrongKind(DocumentId, &'static str),
    /// The document has a newer schema major than this version; it can only be shown.
    #[error("document {0} needs a newer app (schema {1})")]
    ReadOnly(DocumentId, i64),
    /// A text field holds control or format characters.
    #[error("{0} contains control or format characters")]
    ControlCharacters(&'static str),
    /// A text field is too long.
    #[error("{0} is too long")]
    TooLong(&'static str),
    /// The end lies before the start (or a whole-day end is not after the start day).
    #[error("the end is before the start")]
    EndBeforeStart,
    /// Start and end mix a whole day with a time.
    #[error("start and end must both be whole days or both be times")]
    MixedDayAndTime,
    /// Not a colour of the form `#RRGGBB`.
    #[error("invalid colour")]
    InvalidColor,
    /// Not a mail address.
    #[error("invalid mail address")]
    InvalidAddress,
    /// A date or time cannot be stored.
    #[error(transparent)]
    Time(#[from] hive_time::TimeError),
    /// The recurrence rule cannot be read.
    #[error(transparent)]
    Rule(#[from] RuleError),
    /// iCalendar text that cannot be read.
    #[error("invalid iCalendar: {0}")]
    Ics(String),
    /// iCalendar feature this crate refuses instead of misreading it.
    #[error("not supported: {0}")]
    Unsupported(&'static str),
}

pub(crate) fn text_error(field: &'static str, p: hive_record::text::TextProblem) -> CalendarError {
    match p {
        hive_record::text::TextProblem::Control => CalendarError::ControlCharacters(field),
        hive_record::text::TextProblem::TooLong => CalendarError::TooLong(field),
    }
}

impl From<hive_record::WriteError> for CalendarError {
    fn from(e: hive_record::WriteError) -> Self {
        match e {
            hive_record::WriteError::ReadOnly(id, schema) => Self::ReadOnly(id, schema),
            hive_record::WriteError::Sync(e) => Self::Sync(e),
            _ => Self::Ics(e.to_string()),
        }
    }
}
