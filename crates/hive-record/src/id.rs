//! Ids derived from what a document is about, so two devices that make it offline make the same
//! document.
//!
//! They hang on a key of the space. The server sees ids even with end-to-end encryption; without
//! the key it cannot test which addresses someone writes to or which types of tasks they have.

use hive_sync::envelope::DocumentId;
use sha2::{Digest, Sha256};

/// Key of a space for deriving ids: the same on every device of the space, random per
/// installation in the space `local`. The first device that connects a server space brings its
/// `local` key along; later devices take it over.
///
/// Afterwards the key belongs to that space alone. Whoever goes on writing to `local` makes a new
/// random key for it first: with the old one, the ids are those of the documents that moved.
#[derive(Clone, PartialEq, Eq)]
pub struct IdKey(pub [u8; 32]);

impl std::fmt::Debug for IdKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IdKey(..)")
    }
}

/// The digest of `text` under a key. `context` names the module, the use and its version.
#[must_use]
pub fn keyed_digest(context: &[u8], key: &IdKey, extra: &[u8], text: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(context);
    h.update([0]);
    h.update(key.0);
    h.update(extra);
    h.update([0]);
    h.update(text.as_bytes());
    h.finalize().into()
}

/// A digest as document id.
#[must_use]
pub fn derived_id(digest: &[u8; 32]) -> DocumentId {
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // UUID version 8 (custom), RFC 9562 variant.
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    DocumentId::from(uuid::Uuid::from_bytes(bytes))
}
