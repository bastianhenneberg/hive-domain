//! Device side of the envelope: the outbox, receipts and the pull cursor.
//!
//! The store is **append-only** by contract: every write is a `record_*` that a SQL store can do
//! as one `INSERT` (changes, receipts, discards and cursors are separate tables). Nothing in
//! here asks to update or delete a stored change. "Pending" is a query: a change without a
//! receipt and without a discard.

use std::collections::HashSet;

use jiff::Timestamp;

use super::ids::BundleId;
use super::seal::{Seal, SealError};
use super::types::{
    Bundle, ChangeHash, Cursor, Discard, Pulled, Receipt, Rejection, SealedChange, Space,
    StoreError,
};

/// Outbox, receipts and cursor of one device. Implemented by `RustyMail` (`SQLite`), the Wabe
/// (`rusqlite`, append-only tables) and [`MemoryOutbox`].
pub trait OutboxStore {
    /// Append a local change (plain bytes). Recording the same hash again does nothing.
    ///
    /// # Errors
    /// When the store fails.
    fn record_change(
        &mut self,
        space: &Space,
        change: &SealedChange,
        at: Timestamp,
    ) -> Result<(), StoreError>;

    /// Append the relay's answer to a bundle. Every hash in it counts as acknowledged.
    ///
    /// # Errors
    /// When the store fails.
    fn record_receipt(&mut self, receipt: &Receipt) -> Result<(), StoreError>;

    /// Append that the local version of a document was dropped; its listed changes are no
    /// longer pending.
    ///
    /// # Errors
    /// When the store fails.
    fn record_discard(&mut self, discard: &Discard) -> Result<(), StoreError>;

    /// Append a new pull cursor for a space. The latest one counts.
    ///
    /// # Errors
    /// When the store fails.
    fn record_cursor(
        &mut self,
        space: &Space,
        cursor: Cursor,
        at: Timestamp,
    ) -> Result<(), StoreError>;

    /// Changes of the space without receipt and without discard, oldest first, at most `max`.
    ///
    /// # Errors
    /// When the store fails.
    fn pending(&self, space: &Space, max: usize) -> Result<Vec<SealedChange>, StoreError>;

    /// Whether a receipt answered this change.
    ///
    /// # Errors
    /// When the store fails.
    fn is_acknowledged(&self, hash: &ChangeHash) -> Result<bool, StoreError>;

    /// The latest recorded cursor of the space, [`Cursor::START`] if none.
    ///
    /// # Errors
    /// When the store fails.
    fn cursor(&self, space: &Space) -> Result<Cursor, StoreError>;
}

/// The next bundle for a space: pending changes, sealed, at most `max` (capped at
/// [`Bundle::MAX`]). `None` when nothing is pending. Without a receipt the same changes come
/// again next time; the relay recognises them by hash.
///
/// # Errors
/// When the store fails.
pub fn next_bundle(
    store: &impl OutboxStore,
    space: &Space,
    max: usize,
    seal: &impl Seal,
    id: BundleId,
) -> Result<Option<Bundle>, StoreError> {
    let changes = store.pending(space, max.min(Bundle::MAX))?;
    if changes.is_empty() {
        return Ok(None);
    }
    let changes = changes
        .into_iter()
        .map(|c| SealedChange {
            bytes: seal.seal(space, &c.bytes),
            ..c
        })
        .collect();
    Ok(Some(Bundle {
        id,
        space: space.clone(),
        changes,
    }))
}

/// Record the relay's receipt. Returns the rejections (Teams) for the caller to handle, e.g.
/// by dropping the local version of those documents.
///
/// # Errors
/// When the store fails.
pub fn acknowledge(
    store: &mut impl OutboxStore,
    receipt: &Receipt,
) -> Result<Vec<Rejection>, StoreError> {
    store.record_receipt(receipt)?;
    Ok(receipt.rejected.clone())
}

/// Open the changes of a pull (they stay in cursor order).
///
/// # Errors
/// [`SealError`] when one cannot be opened; then nothing should be applied or recorded.
pub fn open_pulled(pulled: &Pulled, seal: &impl Seal) -> Result<Vec<SealedChange>, SealError> {
    pulled
        .changes
        .iter()
        .map(|p| {
            Ok(SealedChange {
                bytes: seal.open(&pulled.space, &p.change.bytes)?,
                ..p.change.clone()
            })
        })
        .collect()
}

/// Record the cursor of a pull after its changes were applied. A cursor that is not newer
/// than the recorded one is ignored (replayed pulls).
///
/// # Errors
/// When the store fails.
pub fn record_pulled(
    store: &mut impl OutboxStore,
    pulled: &Pulled,
    at: Timestamp,
) -> Result<Cursor, StoreError> {
    let current = store.cursor(&pulled.space)?;
    if pulled.next > current {
        store.record_cursor(&pulled.space, pulled.next, at)?;
        return Ok(pulled.next);
    }
    Ok(current)
}

/// In-memory outbox for tests. Keeps every record like an append-only table and logs each
/// write call, so tests can prove that a sync only appends.
#[derive(Debug, Default, Clone)]
pub struct MemoryOutbox {
    changes: Vec<(Space, SealedChange)>,
    known: HashSet<ChangeHash>,
    receipts: Vec<Receipt>,
    answered: HashSet<ChangeHash>,
    discards: Vec<Discard>,
    discarded: HashSet<ChangeHash>,
    cursors: Vec<(Space, Cursor)>,
    writes: Vec<&'static str>,
}

impl MemoryOutbox {
    /// Empty outbox.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Names of all write calls so far, in order.
    #[must_use]
    pub fn writes(&self) -> &[&'static str] {
        &self.writes
    }

    /// Number of stored changes (the append-only change table).
    #[must_use]
    pub fn change_count(&self) -> usize {
        self.changes.len()
    }

    /// All recorded receipts.
    #[must_use]
    pub fn receipts(&self) -> &[Receipt] {
        &self.receipts
    }
}

impl OutboxStore for MemoryOutbox {
    fn record_change(
        &mut self,
        space: &Space,
        change: &SealedChange,
        _at: Timestamp,
    ) -> Result<(), StoreError> {
        self.writes.push("record_change");
        if self.known.insert(change.hash) {
            self.changes.push((space.clone(), change.clone()));
        }
        Ok(())
    }

    fn record_receipt(&mut self, receipt: &Receipt) -> Result<(), StoreError> {
        self.writes.push("record_receipt");
        self.answered.extend(receipt.hashes());
        self.receipts.push(receipt.clone());
        Ok(())
    }

    fn record_discard(&mut self, discard: &Discard) -> Result<(), StoreError> {
        self.writes.push("record_discard");
        self.discarded.extend(discard.hashes.iter().copied());
        self.discards.push(discard.clone());
        Ok(())
    }

    fn record_cursor(
        &mut self,
        space: &Space,
        cursor: Cursor,
        _at: Timestamp,
    ) -> Result<(), StoreError> {
        self.writes.push("record_cursor");
        self.cursors.push((space.clone(), cursor));
        Ok(())
    }

    fn pending(&self, space: &Space, max: usize) -> Result<Vec<SealedChange>, StoreError> {
        Ok(self
            .changes
            .iter()
            .filter(|(s, c)| {
                s == space && !self.answered.contains(&c.hash) && !self.discarded.contains(&c.hash)
            })
            .take(max)
            .map(|(_, c)| c.clone())
            .collect())
    }

    fn is_acknowledged(&self, hash: &ChangeHash) -> Result<bool, StoreError> {
        Ok(self.answered.contains(hash))
    }

    fn cursor(&self, space: &Space) -> Result<Cursor, StoreError> {
        Ok(self
            .cursors
            .iter()
            .rev()
            .find(|(s, _)| s == space)
            .map_or(Cursor::START, |(_, c)| *c))
    }
}
