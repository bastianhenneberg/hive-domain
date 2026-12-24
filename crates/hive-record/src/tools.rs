//! What every module's tools share: their effect, their description and their errors.
//!
//! A module defines its tools once (decision 13); the native AI of an app and the MCP tools of
//! a server both call that one definition. The list of tools is closed: what a tool may do is
//! one of [`Effect`]'s variants, and none of them sends anything or reaches outside the
//! records.

use std::fmt;

use hive_sync::envelope::{DocumentId, Space};
use jiff::Timestamp;

/// What a tool does. There is deliberately no variant for sending or for anything outside the
/// records: only a person sends. The enum is not `non_exhaustive`, so a new effect breaks every
/// `match` on it and is decided anew where effects are told apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Effect {
    /// Reads records, changes nothing.
    Read,
    /// Changes the person's own records (create, edit, move, trash, restore).
    ChangeOwn,
    /// Writes a draft a person still has to send.
    Draft,
}

impl Effect {
    /// Stable name: `read`, `change_own`, `draft`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::ChangeOwn => "change_own",
            Self::Draft => "draft",
        }
    }

    /// Whether it changes anything.
    #[must_use]
    pub fn writes(self) -> bool {
        match self {
            Self::Read => false,
            Self::ChangeOwn | Self::Draft => true,
        }
    }
}

impl fmt::Display for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One tool as a model sees it.
#[derive(Clone, Copy, Debug)]
pub struct ToolSpec {
    /// Name, `<module>_<verb>`, as MCP and the native AI call it.
    pub name: &'static str,
    /// What it does, for the model (English).
    pub description: &'static str,
    /// What it may do.
    pub effect: Effect,
    /// JSON Schema of its arguments (an object).
    pub input_schema: fn() -> serde_json::Value,
}

/// Why a tool did not do what it was asked. The variants but [`ToolError::Internal`] are the
/// model's to fix and may be shown to it; `Internal` is the caller's to log.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ToolError {
    /// No tool of this name.
    #[error("unknown tool {0:?}")]
    UnknownTool(String),
    /// The arguments do not fit the schema or a limit.
    #[error("invalid arguments: {0}")]
    InvalidArguments(String),
    /// No record with this id here.
    #[error("{0} not found")]
    NotFound(DocumentId),
    /// The record was written by a newer app and may only be read.
    #[error("{0} needs a newer app and can only be read")]
    ReadOnly(DocumentId),
    /// The record is in the trash; restore it first.
    #[error("{0} is in the trash")]
    Trashed(DocumentId),
    /// It can't be done this way (e.g. no position left between two neighbours).
    #[error("{0}")]
    Refused(&'static str),
    /// Storage or document failure. Not the model's fault; log it, don't show it.
    #[error("internal failure")]
    Internal(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl ToolError {
    /// A failure of the storage or sync layer.
    pub fn internal(e: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Internal(Box::new(e))
    }
}

/// Everything a tool takes from its caller: no clock and no randomness in the modules.
#[derive(Clone, Copy, Debug)]
pub struct ToolContext<'a> {
    /// The space the records are in.
    pub space: &'a Space,
    /// Now.
    pub at: Timestamp,
    /// Who acts, as written into `deleted_by` (e.g. `agent`).
    pub by: &'a str,
    /// A fresh id for a record the call creates (`DocumentId::new` with random bytes).
    pub new_id: DocumentId,
}
