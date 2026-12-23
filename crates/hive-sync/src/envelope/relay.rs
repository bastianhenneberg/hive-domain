//! Relay side: store and hand out changes without reading them.

use std::collections::{BTreeSet, HashMap};

use jiff::Timestamp;

use super::ids::DocumentId;
use super::types::{
    Bundle, ChangeHash, Cursor, DeviceId, Pulled, PulledChange, Receipt, Rejection, SealedChange,
    Space, StoreError,
};

/// Storage of the relay. Append-only: changes and snapshots are only added.
pub trait RelayStore {
    /// Append a change and give it the next cursor of its space.
    ///
    /// # Errors
    /// When the store fails.
    fn append(
        &mut self,
        space: &Space,
        device: &DeviceId,
        change: &SealedChange,
        at: Timestamp,
    ) -> Result<Cursor, StoreError>;

    /// The cursor of an already stored change with this hash.
    ///
    /// # Errors
    /// When the store fails.
    fn find(&self, space: &Space, hash: &ChangeHash) -> Result<Option<Cursor>, StoreError>;

    /// Changes after `after`, in cursor order, at most `limit`.
    ///
    /// # Errors
    /// When the store fails.
    fn since(
        &self,
        space: &Space,
        after: Cursor,
        limit: usize,
    ) -> Result<Vec<PulledChange>, StoreError>;

    /// Highest cursor of the space.
    ///
    /// # Errors
    /// When the store fails.
    fn head(&self, space: &Space) -> Result<Cursor, StoreError>;

    /// Append a snapshot of a document (made and sealed by a device) covering changes up to `up_to`.
    ///
    /// # Errors
    /// When the store fails.
    fn append_snapshot(
        &mut self,
        space: &Space,
        document: DocumentId,
        up_to: Cursor,
        bytes: &[u8],
    ) -> Result<(), StoreError>;

    /// The latest snapshot of a document.
    ///
    /// # Errors
    /// When the store fails.
    fn latest_snapshot(
        &self,
        space: &Space,
        document: DocumentId,
    ) -> Result<Option<(Cursor, Vec<u8>)>, StoreError>;
}

/// The relay's operations over a [`RelayStore`]. It never opens a change.
#[derive(Debug, Clone, Copy)]
pub struct Relay;

impl Relay {
    /// Accept a bundle. Changes already stored (same hash) keep their cursor and count as
    /// accepted, so a bundle can be sent again safely.
    ///
    /// # Errors
    /// When the store fails.
    pub fn accept(
        store: &mut impl RelayStore,
        device: &DeviceId,
        bundle: &Bundle,
        at: Timestamp,
    ) -> Result<Receipt, StoreError> {
        Self::accept_with(store, device, bundle, at, |_| None)
    }

    /// Like [`Relay::accept`], with a check for servers that are master (Teams): `check` returns
    /// a reason to reject a new change; then all new changes of that document in the bundle are
    /// rejected and nothing of it is stored.
    ///
    /// # Errors
    /// When the store fails.
    pub fn accept_with(
        store: &mut impl RelayStore,
        device: &DeviceId,
        bundle: &Bundle,
        at: Timestamp,
        mut check: impl FnMut(&SealedChange) -> Option<String>,
    ) -> Result<Receipt, StoreError> {
        let space = &bundle.space;
        let mut known = BTreeSet::new();
        let mut reasons: HashMap<DocumentId, String> = HashMap::new();
        for change in &bundle.changes {
            if store.find(space, &change.hash)?.is_some() {
                known.insert(change.hash);
            } else if !reasons.contains_key(&change.document)
                && let Some(reason) = check(change)
            {
                reasons.insert(change.document, reason);
            }
        }
        let mut accepted = Vec::new();
        let mut rejected: Vec<Rejection> = Vec::new();
        for change in &bundle.changes {
            if known.contains(&change.hash) {
                accepted.push(change.hash);
            } else if let Some(reason) = reasons.get(&change.document) {
                if let Some(r) = rejected.iter_mut().find(|r| r.document == change.document) {
                    r.hashes.push(change.hash);
                } else {
                    rejected.push(Rejection {
                        document: change.document,
                        hashes: vec![change.hash],
                        reason: reason.clone(),
                    });
                }
            } else if store.find(space, &change.hash)?.is_some() {
                // The same hash twice inside one bundle.
                accepted.push(change.hash);
            } else {
                store.append(space, device, change, at)?;
                accepted.push(change.hash);
            }
        }
        Ok(Receipt {
            bundle: bundle.id,
            space: space.clone(),
            at,
            accepted,
            rejected,
            cursor: store.head(space)?,
        })
    }

    /// Changes of a space after `after`, at most `limit` (at least 1).
    ///
    /// # Errors
    /// When the store fails.
    pub fn since(
        store: &impl RelayStore,
        space: &Space,
        after: Cursor,
        limit: usize,
    ) -> Result<Pulled, StoreError> {
        let limit = limit.max(1);
        let mut changes = store.since(space, after, limit + 1)?;
        let more = changes.len() > limit;
        changes.truncate(limit);
        let next = changes.last().map_or(after, |c| c.cursor);
        Ok(Pulled {
            space: space.clone(),
            changes,
            next,
            more,
        })
    }
}

#[derive(Debug, Clone)]
struct Stored {
    cursor: Cursor,
    device: DeviceId,
    change: SealedChange,
}

/// In-memory relay store for tests.
#[derive(Debug, Default, Clone)]
pub struct MemoryRelay {
    spaces: HashMap<Space, Vec<Stored>>,
    by_hash: HashMap<(Space, ChangeHash), Cursor>,
    snapshots: Vec<(Space, DocumentId, Cursor, Vec<u8>)>,
}

impl MemoryRelay {
    /// Empty relay.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stored changes in a space.
    #[must_use]
    pub fn len(&self, space: &Space) -> usize {
        self.spaces.get(space).map_or(0, Vec::len)
    }

    /// Whether the space holds no change.
    #[must_use]
    pub fn is_empty(&self, space: &Space) -> bool {
        self.len(space) == 0
    }

    /// The devices that delivered, in cursor order (for tests).
    #[must_use]
    pub fn devices(&self, space: &Space) -> Vec<DeviceId> {
        self.spaces
            .get(space)
            .map(|v| v.iter().map(|s| s.device.clone()).collect())
            .unwrap_or_default()
    }
}

impl RelayStore for MemoryRelay {
    fn append(
        &mut self,
        space: &Space,
        device: &DeviceId,
        change: &SealedChange,
        _at: Timestamp,
    ) -> Result<Cursor, StoreError> {
        let list = self.spaces.entry(space.clone()).or_default();
        let cursor = list.last().map_or(Cursor::START, |s| s.cursor).next();
        list.push(Stored {
            cursor,
            device: device.clone(),
            change: change.clone(),
        });
        self.by_hash.insert((space.clone(), change.hash), cursor);
        Ok(cursor)
    }

    fn find(&self, space: &Space, hash: &ChangeHash) -> Result<Option<Cursor>, StoreError> {
        Ok(self.by_hash.get(&(space.clone(), *hash)).copied())
    }

    fn since(
        &self,
        space: &Space,
        after: Cursor,
        limit: usize,
    ) -> Result<Vec<PulledChange>, StoreError> {
        Ok(self
            .spaces
            .get(space)
            .map(|v| {
                v.iter()
                    .filter(|s| s.cursor > after)
                    .take(limit)
                    .map(|s| PulledChange {
                        cursor: s.cursor,
                        change: s.change.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    fn head(&self, space: &Space) -> Result<Cursor, StoreError> {
        Ok(self
            .spaces
            .get(space)
            .and_then(|v| v.last())
            .map_or(Cursor::START, |s| s.cursor))
    }

    fn append_snapshot(
        &mut self,
        space: &Space,
        document: DocumentId,
        up_to: Cursor,
        bytes: &[u8],
    ) -> Result<(), StoreError> {
        self.snapshots
            .push((space.clone(), document, up_to, bytes.to_vec()));
        Ok(())
    }

    fn latest_snapshot(
        &self,
        space: &Space,
        document: DocumentId,
    ) -> Result<Option<(Cursor, Vec<u8>)>, StoreError> {
        Ok(self
            .snapshots
            .iter()
            .rev()
            .find(|(s, d, _, _)| s == space && *d == document)
            .map(|(_, _, c, b)| (*c, b.clone())))
    }
}
