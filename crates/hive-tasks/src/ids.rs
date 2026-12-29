//! Ids of documents there is one of per level: derived, so that two devices offline make the
//! same document.

use hive_sync::envelope::{DocumentId, Space};
use sha2::{Digest, Sha256};

/// The id of the one document `what` of this kind on the level of `space`.
///
/// The person's own spaces share one level: what was made without a server keeps its id when it
/// joins one ([`REKEY`](crate::REKEY)). Each team has its own, because a device may keep both in
/// one store.
pub(crate) fn level_id(space: &Space, kind: &str, what: &str) -> DocumentId {
    let level = match space {
        Space::Local | Space::Personal(_) => String::new(),
        Space::Teams(_) => space.to_string(),
    };
    let mut hash = Sha256::new();
    for part in ["hive-tasks/v1", kind, &level, what] {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    let digest: [u8; 32] = hash.finalize().into();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    // UUID version 8 (custom), RFC 9562 variant.
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    DocumentId::from(uuid::Uuid::from_bytes(bytes))
}
