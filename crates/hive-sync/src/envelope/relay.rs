//! Relay side: store and hand out changes without reading them.
//!
//! The decisions (what is new, what is a duplicate, what is refused) are pure functions over
//! what the store answered, so a server with an async database runs the same logic inside its
//! own transaction: it asks [`RelayStore::known`] and [`RelayStore::purged`] in two queries, calls
//! [`Relay::prepare`], writes [`Prepared::to_append`] in one statement and answers with
//! [`Prepared::receipt`]. [`Relay::accept_with`] does exactly that over a synchronous store.

use std::collections::{BTreeMap, HashMap, HashSet};

use jiff::Timestamp;

use super::ids::DocumentId;
use super::types::{
    Bootstrap, Bundle, ChangeHash, Cursor, DeviceId, Pulled, PulledChange, PulledTombstone,
    Receipt, RejectReason, Rejection, SealedChange, Snapshot, Space, StoreError,
};

/// One entry of a space at the relay, in cursor order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelayEntry {
    /// A stored change.
    Change(PulledChange),
    /// A document deleted for good.
    Tombstone(PulledTombstone),
}

impl RelayEntry {
    /// Its cursor.
    #[must_use]
    pub fn cursor(&self) -> Cursor {
        match self {
            Self::Change(c) => c.cursor,
            Self::Tombstone(t) => t.cursor,
        }
    }
}

/// Storage of the relay. Changes, tombstones and snapshots are only added; the one exception is
/// [`RelayStore::forget`], which drops the bytes of a document after its tombstone (that is what
/// "deleted for good" means). Every method answers for many items at once, so a database store
/// needs one query each, however large the bundle.
pub trait RelayStore {
    /// Which of these hashes are stored in the space.
    ///
    /// # Errors
    /// When the store fails.
    fn known(
        &self,
        space: &Space,
        hashes: &[ChangeHash],
    ) -> Result<HashSet<ChangeHash>, StoreError>;

    /// Which of these documents have a tombstone in the space.
    ///
    /// # Errors
    /// When the store fails.
    fn purged(
        &self,
        space: &Space,
        documents: &[DocumentId],
    ) -> Result<HashSet<DocumentId>, StoreError>;

    /// Append changes in this order, giving them the next cursors of their space. Returns the
    /// new highest cursor.
    ///
    /// # Errors
    /// When the store fails.
    fn append_all(
        &mut self,
        space: &Space,
        device: &DeviceId,
        changes: &[&SealedChange],
        at: Timestamp,
    ) -> Result<Cursor, StoreError>;

    /// Append a tombstone for each document in this order, each with the next cursor of the
    /// space. Returns the new highest cursor.
    ///
    /// # Errors
    /// When the store fails.
    fn append_tombstones(
        &mut self,
        space: &Space,
        documents: &[DocumentId],
        at: Timestamp,
    ) -> Result<Cursor, StoreError>;

    /// Drop the stored changes and snapshots of a document that has a tombstone.
    ///
    /// # Errors
    /// When the store fails.
    fn forget(&mut self, space: &Space, document: DocumentId) -> Result<(), StoreError>;

    /// Entries after `after`, in cursor order, at most `limit`.
    ///
    /// # Errors
    /// When the store fails.
    fn since(
        &self,
        space: &Space,
        after: Cursor,
        limit: usize,
    ) -> Result<Vec<RelayEntry>, StoreError>;

    /// Highest cursor of the space.
    ///
    /// # Errors
    /// When the store fails.
    fn head(&self, space: &Space) -> Result<Cursor, StoreError>;

    /// Append a snapshot.
    ///
    /// # Errors
    /// When the store fails.
    fn append_snapshot(&mut self, space: &Space, snapshot: &Snapshot) -> Result<(), StoreError>;

    /// The latest snapshot of a document.
    ///
    /// # Errors
    /// When the store fails.
    fn latest_snapshot(
        &self,
        space: &Space,
        document: DocumentId,
    ) -> Result<Option<Snapshot>, StoreError>;

    /// The latest snapshot of each document of the space that has one.
    ///
    /// # Errors
    /// When the store fails.
    fn latest_snapshots(&self, space: &Space) -> Result<Vec<Snapshot>, StoreError>;

    /// Every document of the space that has changes and no tombstone, with the cursor of its
    /// first stored change.
    ///
    /// # Errors
    /// When the store fails.
    fn documents(&self, space: &Space) -> Result<Vec<(DocumentId, Cursor)>, StoreError>;
}

/// What a bundle comes to, decided before anything is written.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Prepared<'a> {
    /// Hashes the receipt accepts (new or stored before), in bundle order.
    pub accepted: Vec<ChangeHash>,
    /// Refused changes, per document.
    pub rejected: Vec<Rejection>,
    /// New changes to append, in bundle order, each once.
    pub to_append: Vec<&'a SealedChange>,
}

impl Prepared<'_> {
    /// The answer to the bundle once [`Prepared::to_append`] is stored and the space's highest
    /// cursor is `cursor`.
    #[must_use]
    pub fn receipt(self, bundle: &Bundle, at: Timestamp, cursor: Cursor) -> Receipt {
        Receipt {
            bundle: bundle.id,
            space: bundle.space.clone(),
            at,
            accepted: self.accepted,
            rejected: self.rejected,
            cursor,
        }
    }
}

/// A snapshot the relay does not take.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SnapshotError {
    /// It claims changes beyond the space's highest cursor.
    #[error("snapshot covers cursor {}, the space ends at {}", up_to.0, head.0)]
    Ahead {
        /// Its `up_to`.
        up_to: Cursor,
        /// The space's highest cursor.
        head: Cursor,
    },
    /// The document was deleted for good.
    #[error("document {0} was deleted for good")]
    Purged(DocumentId),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The relay's operations. It never opens a change.
#[derive(Debug, Clone, Copy)]
pub struct Relay;

impl Relay {
    /// Decide a bundle from what the store answered: `known` hashes count as accepted (a bundle
    /// may come again), changes of `purged` documents are refused with
    /// [`RejectReason::Purged`], and `check` may refuse a new change (Teams); then every new
    /// change of that document in the bundle is refused and none of it is stored.
    pub fn prepare<'a>(
        bundle: &'a Bundle,
        known: &HashSet<ChangeHash>,
        purged: &HashSet<DocumentId>,
        mut check: impl FnMut(&SealedChange) -> Option<RejectReason>,
    ) -> Prepared<'a> {
        let mut reasons: HashMap<DocumentId, RejectReason> = HashMap::new();
        for change in &bundle.changes {
            if known.contains(&change.hash) || reasons.contains_key(&change.document) {
                continue;
            }
            let reason = if purged.contains(&change.document) {
                Some(RejectReason::Purged)
            } else {
                check(change)
            };
            if let Some(reason) = reason {
                reasons.insert(change.document, reason);
            }
        }
        let mut accepted = Vec::new();
        let mut rejected: Vec<Rejection> = Vec::new();
        let mut to_append = Vec::new();
        let mut new = HashSet::new();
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
            } else {
                // The same hash twice inside one bundle is stored once.
                if new.insert(change.hash) {
                    to_append.push(change);
                }
                accepted.push(change.hash);
            }
        }
        Prepared {
            accepted,
            rejected,
            to_append,
        }
    }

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

    /// Like [`Relay::accept`], with a check for servers that are master (Teams); see
    /// [`Relay::prepare`].
    ///
    /// # Errors
    /// When the store fails.
    pub fn accept_with(
        store: &mut impl RelayStore,
        device: &DeviceId,
        bundle: &Bundle,
        at: Timestamp,
        check: impl FnMut(&SealedChange) -> Option<RejectReason>,
    ) -> Result<Receipt, StoreError> {
        let space = &bundle.space;
        let known = store.known(space, &bundle.hashes())?;
        let purged = store.purged(space, &documents_of(bundle))?;
        let prepared = Self::prepare(bundle, &known, &purged, check);
        let cursor = if prepared.to_append.is_empty() {
            store.head(space)?
        } else {
            store.append_all(space, device, &prepared.to_append, at)?
        };
        Ok(prepared.receipt(bundle, at, cursor))
    }

    /// Entries of a space after `after`, at most `limit` (at least 1), split into changes and
    /// tombstones. `next` is the cursor of the last entry handed out.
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
        let mut entries = store.since(space, after, limit + 1)?;
        let more = entries.len() > limit;
        entries.truncate(limit);
        Ok(Self::pulled(space, after, entries, more))
    }

    /// Build the answer from entries the caller read itself (at most its limit) and whether more
    /// are waiting; for a server that reads them with its own query.
    #[must_use]
    pub fn pulled(space: &Space, after: Cursor, entries: Vec<RelayEntry>, more: bool) -> Pulled {
        let next = entries.last().map_or(after, RelayEntry::cursor);
        let mut changes = Vec::new();
        let mut purged = Vec::new();
        for entry in entries {
            match entry {
                RelayEntry::Change(c) => changes.push(c),
                RelayEntry::Tombstone(t) => purged.push(t),
            }
        }
        Pulled {
            space: space.clone(),
            changes,
            purged,
            next,
            more,
        }
    }

    /// Delete documents for good: a tombstone for each one not deleted yet, then their changes
    /// and snapshots are dropped. Deleting again changes nothing. Returns the space's highest
    /// cursor.
    ///
    /// # Errors
    /// When the store fails.
    pub fn purge(
        store: &mut impl RelayStore,
        space: &Space,
        documents: &[DocumentId],
        at: Timestamp,
    ) -> Result<Cursor, StoreError> {
        let already = store.purged(space, documents)?;
        let mut seen = HashSet::new();
        let fresh: Vec<DocumentId> = documents
            .iter()
            .copied()
            .filter(|d| !already.contains(d) && seen.insert(*d))
            .collect();
        if fresh.is_empty() {
            return store.head(space);
        }
        let head = store.append_tombstones(space, &fresh, at)?;
        for document in fresh {
            store.forget(space, document)?;
        }
        Ok(head)
    }

    /// Keep a snapshot a device made.
    ///
    /// # Errors
    /// [`SnapshotError::Ahead`], [`SnapshotError::Purged`], or when the store fails.
    pub fn put_snapshot(
        store: &mut impl RelayStore,
        space: &Space,
        snapshot: &Snapshot,
    ) -> Result<(), SnapshotError> {
        let head = store.head(space)?;
        if snapshot.up_to > head {
            return Err(SnapshotError::Ahead {
                up_to: snapshot.up_to,
                head,
            });
        }
        if store
            .purged(space, &[snapshot.document])?
            .contains(&snapshot.document)
        {
            return Err(SnapshotError::Purged(snapshot.document));
        }
        store.append_snapshot(space, snapshot)?;
        Ok(())
    }

    /// Where a new device starts: the latest snapshots, and the lowest cursor that every
    /// document still needs changes from (its snapshot's `up_to`, or just before its first
    /// change when it has none).
    ///
    /// # Errors
    /// When the store fails.
    pub fn bootstrap(store: &impl RelayStore, space: &Space) -> Result<Bootstrap, StoreError> {
        let snapshots = store.latest_snapshots(space)?;
        let covered: HashMap<DocumentId, Cursor> =
            snapshots.iter().map(|s| (s.document, s.up_to)).collect();
        let resume = store
            .documents(space)?
            .into_iter()
            .map(|(d, first)| {
                covered
                    .get(&d)
                    .copied()
                    .unwrap_or(Cursor(first.0.saturating_sub(1)))
            })
            .min();
        let resume = match resume {
            Some(c) => c,
            None => store.head(space)?,
        };
        Ok(Bootstrap {
            space: space.clone(),
            snapshots,
            resume,
        })
    }
}

fn documents_of(bundle: &Bundle) -> Vec<DocumentId> {
    let mut seen = HashSet::new();
    bundle
        .changes
        .iter()
        .map(|c| c.document)
        .filter(|d| seen.insert(*d))
        .collect()
}

#[derive(Debug, Clone)]
struct Stored {
    device: DeviceId,
    entry: RelayEntry,
}

/// In-memory relay store for tests. Logs each writing store call, so tests can count them.
#[derive(Debug, Default, Clone)]
pub struct MemoryRelay {
    spaces: HashMap<Space, Vec<Stored>>,
    by_hash: HashMap<(Space, ChangeHash), Cursor>,
    heads: HashMap<Space, Cursor>,
    tombstones: HashSet<(Space, DocumentId)>,
    snapshots: Vec<(Space, Snapshot)>,
    calls: Vec<&'static str>,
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
        self.spaces.get(space).map_or(0, |v| {
            v.iter()
                .filter(|s| matches!(s.entry, RelayEntry::Change(_)))
                .count()
        })
    }

    /// Whether the space holds no change.
    #[must_use]
    pub fn is_empty(&self, space: &Space) -> bool {
        self.len(space) == 0
    }

    /// The devices that delivered changes, in cursor order (for tests).
    #[must_use]
    pub fn devices(&self, space: &Space) -> Vec<DeviceId> {
        self.spaces
            .get(space)
            .map(|v| {
                v.iter()
                    .filter(|s| matches!(s.entry, RelayEntry::Change(_)))
                    .map(|s| s.device.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Number of stored snapshots in a space.
    #[must_use]
    pub fn snapshot_count(&self, space: &Space) -> usize {
        self.snapshots.iter().filter(|(s, _)| s == space).count()
    }

    /// Names of the writing store calls so far, in order (for tests).
    #[must_use]
    pub fn calls(&self) -> &[&'static str] {
        &self.calls
    }

    fn next(&mut self, space: &Space) -> Cursor {
        let head = self.heads.entry(space.clone()).or_default();
        *head = head.next();
        *head
    }
}

impl RelayStore for MemoryRelay {
    fn known(
        &self,
        space: &Space,
        hashes: &[ChangeHash],
    ) -> Result<HashSet<ChangeHash>, StoreError> {
        Ok(hashes
            .iter()
            .filter(|h| self.by_hash.contains_key(&(space.clone(), **h)))
            .copied()
            .collect())
    }

    fn purged(
        &self,
        space: &Space,
        documents: &[DocumentId],
    ) -> Result<HashSet<DocumentId>, StoreError> {
        Ok(documents
            .iter()
            .filter(|d| self.tombstones.contains(&(space.clone(), **d)))
            .copied()
            .collect())
    }

    fn append_all(
        &mut self,
        space: &Space,
        device: &DeviceId,
        changes: &[&SealedChange],
        _at: Timestamp,
    ) -> Result<Cursor, StoreError> {
        self.calls.push("append_all");
        for change in changes {
            let cursor = self.next(space);
            self.by_hash.insert((space.clone(), change.hash), cursor);
            self.spaces.entry(space.clone()).or_default().push(Stored {
                device: device.clone(),
                entry: RelayEntry::Change(PulledChange {
                    cursor,
                    change: (*change).clone(),
                }),
            });
        }
        self.head(space)
    }

    fn append_tombstones(
        &mut self,
        space: &Space,
        documents: &[DocumentId],
        at: Timestamp,
    ) -> Result<Cursor, StoreError> {
        self.calls.push("append_tombstones");
        for document in documents {
            let cursor = self.next(space);
            self.tombstones.insert((space.clone(), *document));
            self.spaces.entry(space.clone()).or_default().push(Stored {
                device: DeviceId(String::new()),
                entry: RelayEntry::Tombstone(PulledTombstone {
                    cursor,
                    document: *document,
                    at,
                }),
            });
        }
        self.head(space)
    }

    fn forget(&mut self, space: &Space, document: DocumentId) -> Result<(), StoreError> {
        self.calls.push("forget");
        if let Some(list) = self.spaces.get_mut(space) {
            list.retain(|s| match &s.entry {
                RelayEntry::Change(c) => c.change.document != document,
                RelayEntry::Tombstone(_) => true,
            });
        }
        let still: HashSet<ChangeHash> = self
            .spaces
            .get(space)
            .into_iter()
            .flatten()
            .filter_map(|s| match &s.entry {
                RelayEntry::Change(c) => Some(c.change.hash),
                RelayEntry::Tombstone(_) => None,
            })
            .collect();
        self.by_hash
            .retain(|(s, h), _| s != space || still.contains(h));
        self.snapshots
            .retain(|(s, snap)| s != space || snap.document != document);
        Ok(())
    }

    fn since(
        &self,
        space: &Space,
        after: Cursor,
        limit: usize,
    ) -> Result<Vec<RelayEntry>, StoreError> {
        Ok(self
            .spaces
            .get(space)
            .map(|v| {
                v.iter()
                    .filter(|s| s.entry.cursor() > after)
                    .take(limit)
                    .map(|s| s.entry.clone())
                    .collect()
            })
            .unwrap_or_default())
    }

    fn head(&self, space: &Space) -> Result<Cursor, StoreError> {
        Ok(self.heads.get(space).copied().unwrap_or(Cursor::START))
    }

    fn append_snapshot(&mut self, space: &Space, snapshot: &Snapshot) -> Result<(), StoreError> {
        self.calls.push("append_snapshot");
        self.snapshots.push((space.clone(), snapshot.clone()));
        Ok(())
    }

    fn latest_snapshot(
        &self,
        space: &Space,
        document: DocumentId,
    ) -> Result<Option<Snapshot>, StoreError> {
        Ok(self
            .snapshots
            .iter()
            .rev()
            .find(|(s, snap)| s == space && snap.document == document)
            .map(|(_, snap)| snap.clone()))
    }

    fn latest_snapshots(&self, space: &Space) -> Result<Vec<Snapshot>, StoreError> {
        let mut latest: BTreeMap<DocumentId, &Snapshot> = BTreeMap::new();
        for (s, snap) in &self.snapshots {
            if s == space {
                latest.insert(snap.document, snap);
            }
        }
        Ok(latest.into_values().cloned().collect())
    }

    fn documents(&self, space: &Space) -> Result<Vec<(DocumentId, Cursor)>, StoreError> {
        let mut first: BTreeMap<DocumentId, Cursor> = BTreeMap::new();
        for s in self.spaces.get(space).into_iter().flatten() {
            if let RelayEntry::Change(c) = &s.entry {
                first.entry(c.change.document).or_insert(c.cursor);
            }
        }
        Ok(first.into_iter().collect())
    }
}
