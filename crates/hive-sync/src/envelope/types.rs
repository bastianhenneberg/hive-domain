//! Value types of the envelope.

use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::ids::{BundleId, DocumentId};

/// Where a record belongs. Set when it is created, never changed silently.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum Space {
    /// Only this device.
    Local,
    /// Hive Mind Personal on the named server.
    Personal(String),
    /// A Hive Mind Teams server; the server is master there.
    Teams(String),
}

impl Space {
    /// Whether the server of this space may reject a change (Teams).
    #[must_use]
    pub fn server_is_master(&self) -> bool {
        matches!(self, Self::Teams(_))
    }
}

impl fmt::Display for Space {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local => f.write_str("local"),
            Self::Personal(s) => write!(f, "personal:{s}"),
            Self::Teams(s) => write!(f, "teams:{s}"),
        }
    }
}

/// Text that is not a valid value of an envelope type.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid {what}")]
pub struct ParseError {
    what: &'static str,
}

impl ParseError {
    pub(crate) fn new(what: &'static str) -> Self {
        Self { what }
    }
}

fn valid_server(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

impl FromStr for Space {
    type Err = ParseError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "local" {
            return Ok(Self::Local);
        }
        let (kind, server) = s.split_once(':').ok_or(ParseError::new("space"))?;
        if !valid_server(server) {
            return Err(ParseError::new("space"));
        }
        match kind {
            "personal" => Ok(Self::Personal(server.to_owned())),
            "teams" => Ok(Self::Teams(server.to_owned())),
            _ => Err(ParseError::new("space")),
        }
    }
}

impl From<Space> for String {
    fn from(s: Space) -> Self {
        s.to_string()
    }
}

impl TryFrom<String> for Space {
    type Error = ParseError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

/// The device that delivers to the relay.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(pub String);

/// Idempotency key of a change (for Automerge: the change hash, SHA-256).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct ChangeHash(pub [u8; 32]);

impl fmt::Display for ChangeHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for ChangeHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ChangeHash({self})")
    }
}

impl FromStr for ChangeHash {
    type Err = ParseError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = s.as_bytes();
        if bytes.len() != 64 {
            return Err(ParseError::new("change hash"));
        }
        let mut out = [0u8; 32];
        for (i, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
            let text = std::str::from_utf8(pair).map_err(|_| ParseError::new("change hash"))?;
            out[i] = u8::from_str_radix(text, 16).map_err(|_| ParseError::new("change hash"))?;
        }
        Ok(Self(out))
    }
}

impl From<ChangeHash> for String {
    fn from(h: ChangeHash) -> Self {
        h.to_string()
    }
}

impl TryFrom<String> for ChangeHash {
    type Error = ParseError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

/// Position in a space at the relay: "up to here I have everything". Assigned by the relay,
/// strictly increasing per space.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Cursor(pub u64);

impl Cursor {
    /// Before the first change.
    pub const START: Self = Self(0);

    /// The cursor after this one.
    #[must_use]
    pub fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// One change as it travels: the bytes are sealed when the space is end-to-end encrypted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedChange {
    /// The record it belongs to.
    pub document: DocumentId,
    /// Idempotency key, computed by the device from the plain change.
    pub hash: ChangeHash,
    /// Library version that wrote the plain bytes (e.g. `automerge-0.13.0`), so a future
    /// format break is visible instead of a silent gap.
    pub format: String,
    /// Plain or sealed bytes.
    pub bytes: Vec<u8>,
}

/// Changes sent together. At most [`Bundle::MAX`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bundle {
    /// Chosen by the device.
    pub id: BundleId,
    /// All changes belong to this space.
    pub space: Space,
    /// Sealed changes in outbox order.
    pub changes: Vec<SealedChange>,
}

impl Bundle {
    /// Upper bound per bundle (as in the Wabe).
    pub const MAX: usize = 500;

    /// The hashes of all changes in this bundle.
    #[must_use]
    pub fn hashes(&self) -> Vec<ChangeHash> {
        self.changes.iter().map(|c| c.hash).collect()
    }
}

/// The server refused the changes of one document (Teams: the request was rejected).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejection {
    /// The document.
    pub document: DocumentId,
    /// Its changes from the bundle.
    pub hashes: Vec<ChangeHash>,
    /// Reason for display.
    pub reason: String,
}

/// Answer of the relay to a bundle. Stored by the device as its own record; it never changes
/// a stored change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    /// The bundle answered.
    pub bundle: BundleId,
    /// Its space.
    pub space: Space,
    /// When the relay answered (relay time, display only).
    pub at: Timestamp,
    /// Accepted (stored now or earlier).
    pub accepted: Vec<ChangeHash>,
    /// Rejected, per document.
    pub rejected: Vec<Rejection>,
    /// Highest cursor of the space after accepting.
    pub cursor: Cursor,
}

impl Receipt {
    /// Every hash this receipt answers, accepted or rejected.
    #[must_use]
    pub fn hashes(&self) -> Vec<ChangeHash> {
        self.accepted
            .iter()
            .copied()
            .chain(self.rejected.iter().flat_map(|r| r.hashes.iter().copied()))
            .collect()
    }
}

/// The device dropped its local version of a document (Teams rejection). Its own record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discard {
    /// The document.
    pub document: DocumentId,
    /// Outbox changes that no longer need to be sent.
    pub hashes: Vec<ChangeHash>,
    /// When (device time, display only).
    pub at: Timestamp,
}

/// One change with the cursor the relay gave it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PulledChange {
    /// Its position.
    pub cursor: Cursor,
    /// The change, still sealed.
    pub change: SealedChange,
}

/// Answer to "changes since cursor".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pulled {
    /// The space.
    pub space: Space,
    /// Changes in cursor order.
    pub changes: Vec<PulledChange>,
    /// Ask with this next time.
    pub next: Cursor,
    /// More changes are waiting.
    pub more: bool,
}

/// A store failed. Wraps the error of the implementation (`SQLite`, Postgres …).
#[derive(Debug, thiserror::Error)]
#[error("store: {0}")]
pub struct StoreError(#[source] Box<dyn std::error::Error + Send + Sync>);

impl StoreError {
    /// Wrap an implementation error.
    pub fn new(e: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self(Box::new(e))
    }
}
