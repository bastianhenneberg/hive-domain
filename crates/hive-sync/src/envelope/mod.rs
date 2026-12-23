//! The envelope: what travels between device and relay, without looking inside.

mod ids;
mod outbox;
mod relay;
mod seal;
mod types;

pub use ids::{BundleId, DocumentId};
pub use outbox::{MemoryOutbox, OutboxStore, acknowledge, next_bundle, open_pulled, record_pulled};
pub use relay::{MemoryRelay, Relay, RelayStore};
pub use seal::{NoSeal, Seal, SealError};
pub use types::{
    Bundle, ChangeHash, Cursor, DeviceId, Discard, ParseError, Pulled, PulledChange, Receipt,
    Rejection, SealedChange, Space, StoreError,
};
