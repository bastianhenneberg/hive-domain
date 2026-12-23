//! Storage of documents.

use std::collections::{BTreeMap, HashMap};

use jiff::Timestamp;

use super::value::Actor;
use crate::envelope::{
    ChangeHash, Cursor, Discard, DocumentId, MemoryOutbox, OutboxStore, Receipt, SealedChange,
    Space, StoreError,
};

/// A stored document. This is the document table: overwriting it on save is intended (it is
/// not the append-only change table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredDoc {
    /// Its space.
    pub space: Space,
    /// Kind of record (`task`, `list` …).
    pub kind: String,
    /// Schema major.
    pub schema: i64,
    /// The actor this device writes with in this document.
    pub actor: Actor,
    /// Saved Automerge document (compressed, full history).
    pub bytes: Vec<u8>,
}

/// The records of the space `local` were taken over by a Personal space. Written once per device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adoption {
    /// The space that has them now.
    pub to: Space,
    /// When (device time, display only).
    pub at: Timestamp,
}

/// Documents of one device. Implemented by `RustyMail` (`SQLite`) and the server (Postgres).
pub trait DocStore {
    /// Load a document.
    ///
    /// # Errors
    /// When the store fails.
    fn load(&self, id: DocumentId) -> Result<Option<StoredDoc>, StoreError>;

    /// Save (insert or replace) a document.
    ///
    /// # Errors
    /// When the store fails.
    fn save(&mut self, id: DocumentId, doc: &StoredDoc) -> Result<(), StoreError>;

    /// Append a pulled change whose predecessors are still missing. It is applied again on
    /// the next pull of this document; already applied ones are skipped then.
    ///
    /// # Errors
    /// When the store fails.
    fn record_held(&mut self, id: DocumentId, change: &[u8]) -> Result<(), StoreError>;

    /// All held changes of a document.
    ///
    /// # Errors
    /// When the store fails.
    fn held(&self, id: DocumentId) -> Result<Vec<Vec<u8>>, StoreError>;

    /// Remove a document the relay deleted for good, with its held changes.
    ///
    /// # Errors
    /// When the store fails.
    fn forget(&mut self, id: DocumentId) -> Result<(), StoreError>;

    /// Ids of all documents of a space (to rebuild derived tables).
    ///
    /// # Errors
    /// When the store fails.
    fn documents(&self, space: &Space) -> Result<Vec<DocumentId>, StoreError>;

    /// Run `work` as one transaction over everything this store holds, outbox included: when it
    /// fails (or the process dies), nothing of it remains. In SQL a transaction, or a savepoint
    /// inside the caller's one.
    ///
    /// # Errors
    /// What `work` returned, or when the store fails to begin or commit.
    fn atomically<R, E: From<StoreError>>(
        &mut self,
        work: impl FnOnce(&mut Self) -> Result<R, E>,
    ) -> Result<R, E>
    where
        Self: Sized;

    /// Append that `local` was taken over ([`Replica::adopt_local`](super::Replica::adopt_local)).
    ///
    /// # Errors
    /// When the store fails.
    fn record_adoption(&mut self, adoption: &Adoption) -> Result<(), StoreError>;

    /// The recorded adoption, if there was one.
    ///
    /// # Errors
    /// When the store fails.
    fn adoption(&self) -> Result<Option<Adoption>, StoreError>;
}

/// In-memory documents and outbox, for tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MemoryStore {
    outbox: MemoryOutbox,
    docs: BTreeMap<DocumentId, StoredDoc>,
    held: HashMap<DocumentId, Vec<Vec<u8>>>,
    adoption: Option<Adoption>,
}

impl MemoryStore {
    /// Empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The outbox part (write log, receipts).
    #[must_use]
    pub fn outbox(&self) -> &MemoryOutbox {
        &self.outbox
    }
}

impl DocStore for MemoryStore {
    fn load(&self, id: DocumentId) -> Result<Option<StoredDoc>, StoreError> {
        Ok(self.docs.get(&id).cloned())
    }

    fn save(&mut self, id: DocumentId, doc: &StoredDoc) -> Result<(), StoreError> {
        self.docs.insert(id, doc.clone());
        Ok(())
    }

    fn record_held(&mut self, id: DocumentId, change: &[u8]) -> Result<(), StoreError> {
        let list = self.held.entry(id).or_default();
        if !list.iter().any(|c| c == change) {
            list.push(change.to_vec());
        }
        Ok(())
    }

    fn held(&self, id: DocumentId) -> Result<Vec<Vec<u8>>, StoreError> {
        Ok(self.held.get(&id).cloned().unwrap_or_default())
    }

    fn forget(&mut self, id: DocumentId) -> Result<(), StoreError> {
        self.docs.remove(&id);
        self.held.remove(&id);
        Ok(())
    }

    fn documents(&self, space: &Space) -> Result<Vec<DocumentId>, StoreError> {
        Ok(self
            .docs
            .iter()
            .filter(|(_, d)| &d.space == space)
            .map(|(id, _)| *id)
            .collect())
    }

    fn atomically<R, E: From<StoreError>>(
        &mut self,
        work: impl FnOnce(&mut Self) -> Result<R, E>,
    ) -> Result<R, E> {
        let before = self.clone();
        let result = work(self);
        if result.is_err() {
            *self = before;
        }
        result
    }

    fn record_adoption(&mut self, adoption: &Adoption) -> Result<(), StoreError> {
        self.adoption = Some(adoption.clone());
        Ok(())
    }

    fn adoption(&self) -> Result<Option<Adoption>, StoreError> {
        Ok(self.adoption.clone())
    }
}

impl OutboxStore for MemoryStore {
    fn record_change(
        &mut self,
        space: &Space,
        change: &SealedChange,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        self.outbox.record_change(space, change, at)
    }

    fn record_receipt(&mut self, receipt: &Receipt) -> Result<(), StoreError> {
        self.outbox.record_receipt(receipt)
    }

    fn record_discard(&mut self, discard: &Discard) -> Result<(), StoreError> {
        self.outbox.record_discard(discard)
    }

    fn record_cursor(
        &mut self,
        space: &Space,
        cursor: Cursor,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        self.outbox.record_cursor(space, cursor, at)
    }

    fn pending(&self, space: &Space, max: usize) -> Result<Vec<SealedChange>, StoreError> {
        self.outbox.pending(space, max)
    }

    fn is_acknowledged(&self, space: &Space, hash: &ChangeHash) -> Result<bool, StoreError> {
        self.outbox.is_acknowledged(space, hash)
    }

    fn was_synced(&self, space: &Space) -> Result<bool, StoreError> {
        self.outbox.was_synced(space)
    }

    fn cursor(&self, space: &Space) -> Result<Cursor, StoreError> {
        self.outbox.cursor(space)
    }
}
