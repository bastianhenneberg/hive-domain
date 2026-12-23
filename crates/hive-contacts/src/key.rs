//! Keyed ids and short tags.
//!
//! An address entry gets its id from its canonical address and a key of the space, so two
//! devices that meet the same address offline create the same document. With the key, the
//! server (which sees ids even with end-to-end encryption) cannot test which addresses someone
//! writes to.

use hive_sync::envelope::DocumentId;
use sha2::{Digest, Sha256};

use crate::address::Address;

const ADDRESS_CONTEXT: &[u8] = b"hive-contacts/address/v1";
const ACCOUNT_CONTEXT: &[u8] = b"hive-contacts/account/v1";
const HEX: &[u8; 16] = b"0123456789abcdef";

/// Key of a space for deriving ids: the same on every device of the space, random per
/// installation in the space `local`. The first device that connects a server space brings its
/// `local` key along; later devices take it over.
#[derive(Clone, PartialEq, Eq)]
pub struct IdKey(pub [u8; 32]);

impl std::fmt::Debug for IdKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IdKey(..)")
    }
}

fn digest(context: &[u8], key: &IdKey, extra: &[u8], text: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(context);
    h.update([0]);
    h.update(key.0);
    h.update(extra);
    h.update([0]);
    h.update(text.as_bytes());
    h.finalize().into()
}

/// The id of the address entry for `address`. `generation` starts at 0 and goes up only when the
/// id of a lower generation was deleted for good (its tombstone blocks it).
#[must_use]
pub fn address_id(key: &IdKey, address: &Address, generation: u32) -> DocumentId {
    let d = digest(
        ADDRESS_CONTEXT,
        key,
        &generation.to_be_bytes(),
        address.canonical(),
    );
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&d[..16]);
    // UUID version 8 (custom), RFC 9562 variant.
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    DocumentId::from(uuid::Uuid::from_bytes(bytes))
}

/// The id of the first generation that is not deleted for good, at most 64 tries.
pub(crate) fn live_address_id(
    key: &IdKey,
    address: &Address,
    is_purged: &dyn Fn(DocumentId) -> bool,
) -> Option<DocumentId> {
    (0..64)
        .map(|g| address_id(key, address, g))
        .find(|id| !is_purged(*id))
}

/// Which mailbox an observation came from: the same on every device for the same account
/// address (`RustyMail`'s `accounts.id` is local to each device and would count twice). 16 hex
/// characters; the address never appears in plain text.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AccountKey(String);

impl AccountKey {
    /// The key as stored.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The account key of the own mailbox `account`.
#[must_use]
pub fn account_key(key: &IdKey, account: &Address) -> AccountKey {
    let d = digest(ACCOUNT_CONTEXT, key, &[], account.canonical());
    let mut hex = String::with_capacity(16);
    for b in &d[..8] {
        hex.push(char::from(HEX[usize::from(b >> 4)]));
        hex.push(char::from(HEX[usize::from(b & 0xf)]));
    }
    AccountKey(hex)
}

/// A short tag naming a device: `[A-Za-z0-9_-]`, 1 to 32 characters.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tag(String);

/// The text is not a valid [`Tag`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a tag is 1 to 32 characters of A-Z, a-z, 0-9, _ and -")]
pub struct InvalidTag;

impl Tag {
    /// Check a tag.
    ///
    /// # Errors
    /// [`InvalidTag`].
    pub fn new(s: &str) -> Result<Self, InvalidTag> {
        if (1..=32).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            Ok(Self(s.to_owned()))
        } else {
            Err(InvalidTag)
        }
    }

    /// The tag.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
