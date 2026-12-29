//! One Automerge document per record. Automerge stays inside this module.

mod adopt;
mod format;
mod replica;
mod store;
mod text;
mod value;

pub use adopt::{AdoptError, Adopted, KeepIds, Rekey, RekeyError};
pub use replica::{Applied, DocChange, HeldBack, MAX_PLAIN_CHANGE, Replica, SyncError};
pub use store::{Adoption, DocStore, MemoryStore, StoredDoc};
pub use value::{Actor, DocView, Edit, Value};

/// Library version that writes the change bytes; stored with every change (format guard).
pub const FORMAT: &str = "automerge-0.13.0";

/// Field holding the kind of record (`task`, `list` …), written when the document is created.
pub const KIND_FIELD: &str = "kind";
/// Field holding the schema major version, written when the document is created.
pub const SCHEMA_FIELD: &str = "schema";
