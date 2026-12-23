//! Value types of the envelope.

use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::ids::{BundleId, DocumentId};

/// Where a record belongs. Set when it is created, never changed silently.
///
/// Text form: `local`, `personal:<server>/<space id>`, `teams:<server>/<space id>`. The form without
/// a space id (`personal:<server>`), written before 0.5, still reads: it names the account's
/// [primary](SpaceId::PRIMARY) space on that server and writes back unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum Space {
    /// Only this device.
    Local,
    /// A space on a Hive Mind Personal server.
    Personal(Remote),
    /// A space on a Hive Mind Teams server; the server is master there.
    Teams(Remote),
}

impl Space {
    /// Whether the server of this space may reject a change (Teams).
    #[must_use]
    pub fn server_is_master(&self) -> bool {
        matches!(self, Self::Teams(_))
    }

    /// The server and space id, `None` for [`Space::Local`].
    #[must_use]
    pub fn remote(&self) -> Option<&Remote> {
        match self {
            Self::Local => None,
            Self::Personal(r) | Self::Teams(r) => Some(r),
        }
    }
}

/// A space on a server: which server, and which of its spaces. One server holds the spaces of
/// many people (Personal) or teams (Teams), so the server alone does not name a space.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Remote {
    server: ServerName,
    id: SpaceId,
}

impl Remote {
    /// The space `id` on `server`.
    #[must_use]
    pub fn new(server: ServerName, id: SpaceId) -> Self {
        Self { server, id }
    }

    /// The account's primary space on `server` (see [`SpaceId::PRIMARY`]).
    #[must_use]
    pub fn primary(server: ServerName) -> Self {
        Self::new(server, SpaceId::PRIMARY)
    }

    /// The server.
    #[must_use]
    pub fn server(&self) -> &ServerName {
        &self.server
    }

    /// The space on it.
    #[must_use]
    pub fn id(&self) -> SpaceId {
        self.id
    }
}

/// Name of a server as a device knows it, e.g. `hive.example` or `hive.example:8443`: 1 to 253
/// printable ASCII characters without `/` (it separates the space id). An international name
/// comes as punycode (`xn--…`), so no bidirectional override or look-alike letter can hide in it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ServerName(String);

impl ServerName {
    /// Longest name (a DNS name with a port fits).
    pub const MAX: usize = 253;

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ServerName {
    type Err = ParseError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let valid = !s.is_empty()
            && s.len() <= Self::MAX
            && s.bytes().all(|b| b.is_ascii_graphic() && b != b'/');
        if valid {
            Ok(Self(s.to_owned()))
        } else {
            Err(ParseError::new("server name"))
        }
    }
}

impl fmt::Display for ServerName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Id of a space on its server, assigned by the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SpaceId(Uuid);

impl SpaceId {
    /// The account's primary space: what a device names before the server told it the id (and
    /// what the text form before 0.5 meant). The server resolves it from who is asking.
    pub const PRIMARY: Self = Self(Uuid::nil());

    /// The raw UUID.
    #[must_use]
    pub fn uuid(self) -> Uuid {
        self.0
    }
}

impl From<Uuid> for SpaceId {
    fn from(u: Uuid) -> Self {
        Self(u)
    }
}

impl fmt::Display for Space {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, remote) = match self {
            Self::Local => return f.write_str("local"),
            Self::Personal(r) => ("personal", r),
            Self::Teams(r) => ("teams", r),
        };
        if remote.id == SpaceId::PRIMARY {
            write!(f, "{kind}:{}", remote.server)
        } else {
            write!(f, "{kind}:{}/{}", remote.server, remote.id.0)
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

impl FromStr for Space {
    type Err = ParseError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "local" {
            return Ok(Self::Local);
        }
        let (kind, rest) = s.split_once(':').ok_or(ParseError::new("space"))?;
        let remote = match rest.split_once('/') {
            None => Remote::primary(rest.parse().map_err(|_| ParseError::new("space"))?),
            Some((server, id)) => {
                let id = Uuid::try_parse(id).map_err(|_| ParseError::new("space"))?;
                if id.is_nil() {
                    // The primary space has one text form only, the one without an id.
                    return Err(ParseError::new("space"));
                }
                Remote::new(
                    server.parse().map_err(|_| ParseError::new("space"))?,
                    SpaceId(id),
                )
            }
        };
        match kind {
            "personal" => Ok(Self::Personal(remote)),
            "teams" => Ok(Self::Teams(remote)),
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
    /// Plain or sealed bytes. On the wire base64 (JSON) or raw bytes (binary formats).
    #[serde(with = "super::bytes")]
    pub bytes: Vec<u8>,
}

impl SealedChange {
    /// Most bytes of one change (`bytes`, sealed) a server takes, unless it says otherwise.
    pub const MAX_BYTES: usize = 1024 * 1024;

    /// At least as many bytes as this change takes in the JSON of a bundle.
    #[must_use]
    pub fn wire_len(&self) -> usize {
        // Field names, punctuation, the document id (36) and the hash (64) are 149 bytes; the
        // comma between two changes and some room make 160.
        160 + self.format.len() + self.bytes.len().div_ceil(3) * 4
    }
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
    /// Most bytes of a bundle as JSON a server takes, unless it says otherwise.
    pub const MAX_BYTES: usize = 16 * 1024 * 1024;

    /// The hashes of all changes in this bundle.
    #[must_use]
    pub fn hashes(&self) -> Vec<ChangeHash> {
        self.changes.iter().map(|c| c.hash).collect()
    }
}

/// How much one bundle may carry. The default is what `hive-core` takes; a device that read
/// other limits from its server passes those.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BundleLimits {
    /// Changes per bundle; never more than [`Bundle::MAX`].
    pub changes: usize,
    /// Sealed bytes of one change.
    pub change_bytes: usize,
    /// Bytes of the whole bundle as JSON.
    pub body_bytes: usize,
}

impl Default for BundleLimits {
    fn default() -> Self {
        Self {
            changes: Bundle::MAX,
            change_bytes: SealedChange::MAX_BYTES,
            body_bytes: Bundle::MAX_BYTES,
        }
    }
}

/// A pending change no bundle can carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLarge {
    /// Its document. Later changes of it wait as well, they build on this one.
    pub document: DocumentId,
    /// The change.
    pub hash: ChangeHash,
    /// Its sealed bytes.
    pub bytes: usize,
}

/// The server refused the changes of one document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejection {
    /// The document.
    pub document: DocumentId,
    /// Its changes from the bundle.
    pub hashes: Vec<ChangeHash>,
    /// Why, as a code the app translates.
    pub reason: RejectReason,
}

/// Why a server refused the changes of a document. On the wire a short code (`purged`,
/// `forbidden`); any other text, such as the free text versions before 0.5 sent, reads as
/// [`RejectReason::Other`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
#[non_exhaustive]
pub enum RejectReason {
    /// The document was deleted for good (trash period over); its changes are not kept.
    Purged,
    /// The device may not change this document (Teams: rights, archived …).
    Forbidden,
    /// A reason this version does not know, kept as its text.
    Other(String),
}

impl RejectReason {
    /// The wire code.
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::Purged => "purged",
            Self::Forbidden => "forbidden",
            Self::Other(text) => text,
        }
    }
}

impl From<String> for RejectReason {
    fn from(text: String) -> Self {
        match text.as_str() {
            "purged" => Self::Purged,
            "forbidden" => Self::Forbidden,
            _ => Self::Other(text),
        }
    }
}

impl From<RejectReason> for String {
    fn from(r: RejectReason) -> Self {
        match r {
            RejectReason::Other(text) => text,
            known => known.code().to_owned(),
        }
    }
}

impl fmt::Display for RejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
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

/// The device no longer sends changes of a document (Teams rejection, deleted for good, moved to
/// another space). Its own record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discard {
    /// The space they were to be sent to. In another space the same changes still count.
    pub space: Space,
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

/// A document deleted for good, with the cursor its tombstone got. Its changes and snapshots
/// are gone from the relay; devices remove it too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PulledTombstone {
    /// Its position, in the same order as the changes.
    pub cursor: Cursor,
    /// The document.
    pub document: DocumentId,
    /// When the relay deleted it (relay time, display only).
    pub at: Timestamp,
}

/// Answer to "changes since cursor".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pulled {
    /// The space.
    pub space: Space,
    /// Changes in cursor order.
    pub changes: Vec<PulledChange>,
    /// Tombstones in the same cursor range, in cursor order. Absent in answers before 0.5.
    #[serde(default)]
    pub purged: Vec<PulledTombstone>,
    /// Ask with this next time.
    pub next: Cursor,
    /// More changes are waiting.
    pub more: bool,
}

/// The whole state of one document, made (and sealed) by a device, covering every change of its
/// space up to `up_to`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// The document.
    pub document: DocumentId,
    /// Changes of the space up to this cursor are in it.
    pub up_to: Cursor,
    /// Library version that wrote the plain bytes (format guard).
    pub format: String,
    /// Plain or sealed bytes. On the wire base64 (JSON) or raw bytes (binary formats).
    #[serde(with = "super::bytes")]
    pub bytes: Vec<u8>,
}

/// Where a new device starts: the latest snapshot of each document, and the cursor to pull
/// from afterwards. Changes before `resume` are all inside the snapshots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bootstrap {
    /// The space.
    pub space: Space,
    /// Latest snapshot per document that has one.
    pub snapshots: Vec<Snapshot>,
    /// Pull from here.
    pub resume: Cursor,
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
