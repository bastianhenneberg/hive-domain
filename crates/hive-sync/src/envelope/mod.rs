//! The envelope: what travels between device and relay, without looking inside.

mod bytes;
mod ids;
mod outbox;
mod relay;
mod seal;
mod types;

pub use ids::{BundleId, DocumentId};
#[cfg(feature = "doc")]
pub(crate) use outbox::advance;
pub use outbox::{
    BundleError, MemoryOutbox, OutboxStore, acknowledge, next_bundle, open_pulled, record_pulled,
};
pub use relay::{MemoryRelay, Prepared, Relay, RelayEntry, RelayStore, SnapshotError};
pub use seal::{NoSeal, Seal, SealError};
pub use types::{
    Bootstrap, Bundle, BundleLimits, ChangeHash, Cursor, DeviceId, Discard, ParseError, Pulled,
    PulledChange, PulledTombstone, Receipt, RejectReason, Rejection, Remote, SealedChange,
    ServerName, Snapshot, Space, SpaceId, StoreError, TooLarge,
};
