//! Device side of the envelope: the outbox, receipts and the pull cursor.
//!
//! The store is **append-only** by contract: every write is a `record_*` that a SQL store can do
//! as one `INSERT` (changes, receipts, discards and cursors are separate tables). Nothing in
//! here asks to update or delete a stored change. "Pending" is a query: a change without a
//! receipt and without a discard.
//!
//! A change is identified by its hash **within its space** (in SQL: unique over both), as at the
//! relay. Receipts and discards name their space and count there only, so a change can be
//! discarded in one space and be pending in another.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;

use super::ids::{BundleId, DocumentId};
use super::seal::{Seal, SealError};
use super::types::{
    Bundle, BundleLimits, ChangeHash, Cursor, Discard, Pulled, Receipt, Rejection, SealedChange,
    Space, StoreError, TooLarge,
};

/// Outbox, receipts and cursor of one device. Implemented by `RustyMail` (`SQLite`), the Wabe
/// (`rusqlite`, append-only tables) and [`MemoryOutbox`].
pub trait OutboxStore {
    /// Append a local change (plain bytes). Recording the same hash again in the
    /// same space does nothing.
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

    /// Whether a receipt of this space answered the change.
    ///
    /// # Errors
    /// When the store fails.
    fn is_acknowledged(&self, space: &Space, hash: &ChangeHash) -> Result<bool, StoreError>;

    /// Whether this device ever synced the space: any receipt or cursor is recorded for it.
    ///
    /// # Errors
    /// When the store fails.
    fn was_synced(&self, space: &Space) -> Result<bool, StoreError>;

    /// The latest recorded cursor of the space, [`Cursor::START`] if none.
    ///
    /// # Errors
    /// When the store fails.
    fn cursor(&self, space: &Space) -> Result<Cursor, StoreError>;
}

/// Why there is no next bundle although changes are pending.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BundleError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Nothing else is left to send: these changes are larger than the limits allow.
    #[error("{} change(s) too large to send, first in document {}", .0.len(), .0.first().map(|t| t.document.to_string()).unwrap_or_default())]
    TooLarge(Vec<TooLarge>),
}

/// How many pending changes are read at first; doubled while the bundle has room. Reading all
/// [`Bundle::MAX`] at once could load hundreds of megabytes of which a bundle takes 16.
const FIRST_READ: usize = 32;
/// Room for the bundle's own fields (id, space name) in its JSON.
const BUNDLE_FRAME: usize = 1024;

/// The next bundle for a space: pending changes, sealed, oldest first, within `limits`. `None`
/// when nothing is pending, and always for [`Space::Local`], which has no server. Without a
/// receipt the same changes come again next time; the relay recognises them by hash.
///
/// A change that is too large holds back its document only. The others are sent first; then the
/// error names every change that is stuck, on every call until it is discarded.
///
/// # Errors
/// [`BundleError::TooLarge`] when only changes that are too large (and later ones of the same
/// documents) are left; when the store fails.
pub fn next_bundle(
    store: &impl OutboxStore,
    space: &Space,
    limits: &BundleLimits,
    seal: &impl Seal,
    id: BundleId,
) -> Result<Option<Bundle>, BundleError> {
    let most = limits.changes.min(Bundle::MAX);
    if *space == Space::Local || most == 0 {
        return Ok(None);
    }
    let room = limits.body_bytes.saturating_sub(BUNDLE_FRAME);
    let mut size = 0usize;
    let mut changes: Vec<SealedChange> = Vec::new();
    let mut stuck: HashMap<DocumentId, TooLarge> = HashMap::new();
    let mut read = 0;
    let mut ask = FIRST_READ.min(most);
    'fill: loop {
        let pending = store.pending(space, ask)?;
        let found = pending.len();
        for change in pending.into_iter().skip(read) {
            if stuck.contains_key(&change.document) {
                continue;
            }
            let sealed = SealedChange {
                bytes: seal.seal(space, &change.bytes),
                ..change
            };
            let wire = sealed.wire_len();
            if sealed.bytes.len() > limits.change_bytes || wire > room {
                stuck.insert(
                    sealed.document,
                    TooLarge {
                        document: sealed.document,
                        hash: sealed.hash,
                        bytes: sealed.bytes.len(),
                    },
                );
                continue;
            }
            if size + wire > room {
                break 'fill;
            }
            size += wire;
            changes.push(sealed);
            if changes.len() == most {
                break 'fill;
            }
        }
        if found < ask {
            break;
        }
        read = found;
        ask = ask.saturating_mul(2);
    }
    if changes.is_empty() {
        if stuck.is_empty() {
            return Ok(None);
        }
        let mut stuck: Vec<TooLarge> = stuck.into_values().collect();
        stuck.sort_by_key(|t| t.document);
        return Err(BundleError::TooLarge(stuck));
    }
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
    advance(store, &pulled.space, pulled.next, at)
}

/// Record `next` as the cursor of the space unless the recorded one is as new; returns the one
/// that counts.
pub(crate) fn advance(
    store: &mut impl OutboxStore,
    space: &Space,
    next: Cursor,
    at: Timestamp,
) -> Result<Cursor, StoreError> {
    let current = store.cursor(space)?;
    if next > current {
        store.record_cursor(space, next, at)?;
        return Ok(next);
    }
    Ok(current)
}

/// In-memory outbox for tests. Keeps every record like an append-only table and logs each
/// write call, so tests can prove that a sync only appends.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MemoryOutbox {
    changes: Vec<(Space, SealedChange)>,
    known: HashSet<(Space, ChangeHash)>,
    receipts: Vec<Receipt>,
    answered: HashSet<(Space, ChangeHash)>,
    discards: Vec<Discard>,
    discarded: HashSet<(Space, ChangeHash)>,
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
        if self.known.insert((space.clone(), change.hash)) {
            self.changes.push((space.clone(), change.clone()));
        }
        Ok(())
    }

    fn record_receipt(&mut self, receipt: &Receipt) -> Result<(), StoreError> {
        self.writes.push("record_receipt");
        self.answered.extend(
            receipt
                .hashes()
                .into_iter()
                .map(|h| (receipt.space.clone(), h)),
        );
        self.receipts.push(receipt.clone());
        Ok(())
    }

    fn record_discard(&mut self, discard: &Discard) -> Result<(), StoreError> {
        self.writes.push("record_discard");
        self.discarded
            .extend(discard.hashes.iter().map(|h| (discard.space.clone(), *h)));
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
                let key = (s.clone(), c.hash);
                s == space && !self.answered.contains(&key) && !self.discarded.contains(&key)
            })
            .take(max)
            .map(|(_, c)| c.clone())
            .collect())
    }

    fn is_acknowledged(&self, space: &Space, hash: &ChangeHash) -> Result<bool, StoreError> {
        Ok(self.answered.contains(&(space.clone(), *hash)))
    }

    fn was_synced(&self, space: &Space) -> Result<bool, StoreError> {
        Ok(self.receipts.iter().any(|r| &r.space == space)
            || self.cursors.iter().any(|(s, _)| s == space))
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
