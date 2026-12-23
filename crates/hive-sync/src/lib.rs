//! Sync core for Hive Mind and `RustyMail`.
//!
//! Two layers:
//!
//! - [`envelope`]: bundles, cursor, receipts, sealing, the append-only outbox and the blind
//!   relay. It knows nothing about document contents and does not depend on Automerge, so other
//!   programs (the Wabe) can use it with `default-features = false`.
//! - `doc` (feature `doc`, on by default): one Automerge document per record, local edits into
//!   the outbox, applying pulled changes with changed and conflicted fields. Automerge types never
//!   appear in a public signature.
//!
//! No I/O, no clock, no randomness, no async runtime: time and random bytes are arguments.

pub mod envelope;

#[cfg(feature = "doc")]
pub mod doc;
