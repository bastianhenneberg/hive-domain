//! One device: local edits, bundles, applying pulled changes.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use automerge::transaction::{CommitOptions, Transactable};
use automerge::{ActorId, AutoCommit, Change, ObjType, PatchAction, Prop, ROOT, ReadDoc};
use jiff::Timestamp;

use super::store::{DocStore, StoredDoc};
use super::value::{Actor, DocView, Edit, Value};
use super::{FORMAT, KIND_FIELD, SCHEMA_FIELD};
use crate::envelope::{
    self, Bundle, BundleId, ChangeHash, Cursor, Discard, DocumentId, OutboxStore, Pulled, Receipt,
    Rejection, Seal, SealError, SealedChange, Space, StoreError,
};

/// Failure of a replica operation.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// A sealed change or snapshot could not be opened.
    #[error(transparent)]
    Seal(#[from] SealError),
    /// No actor was set for this space.
    #[error("no actor for space {0}")]
    NoActor(Space),
    /// The document does not exist on this device.
    #[error("document {0} not found")]
    NotFound(DocumentId),
    /// A document with this id exists already.
    #[error("document {0} exists already")]
    Exists(DocumentId),
    /// A change arrived for a document of another space.
    #[error("document {0} belongs to another space")]
    SpaceMismatch(DocumentId),
    /// Document or change bytes are not readable (format guard).
    #[error("unreadable document data: {0}")]
    Format(String),
}

fn format_err(e: impl std::fmt::Display) -> SyncError {
    SyncError::Format(e.to_string())
}

/// What applying changed in one document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocChange {
    /// The document.
    pub id: DocumentId,
    /// Its kind (`task`, `list` …), empty while still unknown.
    pub kind: String,
    /// The document was new on this device.
    pub created: bool,
    /// Fields whose value or text changed.
    pub changed: Vec<String>,
    /// Fields that are now in conflict (two devices set them concurrently). Includes a field
    /// whose own value won, which did not change on screen.
    pub conflicted: Vec<String>,
}

/// Result of applying a pull.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    /// Documents with changes, ordered by id.
    pub documents: Vec<DocChange>,
    /// Documents the relay deleted for good; removed from this device, their unsent changes
    /// discarded.
    pub purged: Vec<DocumentId>,
    /// The recorded pull cursor.
    pub cursor: Cursor,
}

/// One device with its store and seal.
#[derive(Debug)]
pub struct Replica<S, L> {
    store: S,
    seal: L,
    actors: HashMap<Space, Actor>,
}

fn to_hash(h: automerge::ChangeHash) -> ChangeHash {
    ChangeHash(h.0)
}

fn sorted_heads(doc: &mut AutoCommit) -> Vec<ChangeHash> {
    let mut heads: Vec<ChangeHash> = doc.get_heads().into_iter().map(to_hash).collect();
    heads.sort();
    heads
}

// Automerge 0.13 wants to pick actors itself (from its own random source). This crate keeps
// randomness out and takes the actor from the caller, as the protocol draft requires (one actor
// per installation and space). If a later Automerge drops `with_actor`, only this function changes.
#[expect(
    deprecated,
    reason = "actor chosen by the caller; Automerge's automatic actors would need its own randomness"
)]
fn with_actor(doc: AutoCommit, actor: Actor) -> Result<AutoCommit, SyncError> {
    doc.with_actor(ActorId::from(actor.0.to_vec()))
        .map_err(format_err)
}

fn read_str(doc: &AutoCommit, field: &str) -> Option<String> {
    match doc.get(ROOT, field) {
        Ok(Some((v, _))) => Value::from_automerge(&v).as_str().map(str::to_owned),
        _ => None,
    }
}

fn read_int(doc: &AutoCommit, field: &str) -> Option<i64> {
    match doc.get(ROOT, field) {
        Ok(Some((v, _))) => Value::from_automerge(&v).as_int(),
        _ => None,
    }
}

/// Apply edits; returns whether anything was written.
fn apply_edits(doc: &mut AutoCommit, edits: &[Edit]) -> Result<bool, SyncError> {
    let mut wrote = false;
    for edit in edits {
        match edit {
            Edit::Set(field, value) => {
                let Some(scalar) = value.to_scalar() else {
                    continue;
                };
                let current = doc.get(ROOT, field.as_str()).map_err(format_err)?;
                let conflicted = doc.get_all(ROOT, field.as_str()).map_err(format_err)?.len() > 1;
                let same = matches!(&current, Some((automerge::Value::Scalar(s), _)) if s.as_ref() == &scalar);
                if !same || conflicted {
                    doc.put(ROOT, field.as_str(), scalar).map_err(format_err)?;
                    wrote = true;
                }
            }
            Edit::Text(field, text) => {
                let obj = if let Some((automerge::Value::Object(ObjType::Text), id)) =
                    doc.get(ROOT, field.as_str()).map_err(format_err)?
                {
                    id
                } else {
                    wrote = true;
                    doc.put_object(ROOT, field.as_str(), ObjType::Text)
                        .map_err(format_err)?
                };
                if doc.text(&obj).map_err(format_err)? != *text {
                    doc.update_text(&obj, text).map_err(format_err)?;
                    wrote = true;
                }
            }
        }
    }
    Ok(wrote)
}

/// Field names touched by a list of patches, plus those reported as conflict.
fn touched(patches: &[automerge::Patch]) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut changed = BTreeSet::new();
    let mut conflict = BTreeSet::new();
    for p in patches {
        let field = if p.obj == ROOT {
            match &p.action {
                PatchAction::PutMap { key, .. } | PatchAction::DeleteMap { key } => {
                    Some(key.clone())
                }
                PatchAction::Conflict {
                    prop: Prop::Map(key),
                } => {
                    conflict.insert(key.clone());
                    None
                }
                _ => None,
            }
        } else {
            match p.path.first() {
                Some((_, Prop::Map(key))) => Some(key.clone()),
                _ => None,
            }
        };
        if let PatchAction::PutMap {
            key,
            conflict: true,
            ..
        } = &p.action
            && p.obj == ROOT
        {
            conflict.insert(key.clone());
        }
        if let Some(f) = field {
            changed.insert(f);
        }
    }
    (changed, conflict)
}

impl<S: DocStore + OutboxStore, L: Seal> Replica<S, L> {
    /// A device over a store and a seal.
    pub fn new(store: S, seal: L) -> Self {
        Self {
            store,
            seal,
            actors: HashMap::new(),
        }
    }

    /// Set the actor of this installation for a space.
    #[must_use]
    pub fn with_actor(mut self, space: Space, actor: Actor) -> Self {
        self.actors.insert(space, actor);
        self
    }

    /// The store.
    pub fn store(&self) -> &S {
        &self.store
    }

    fn actor(&self, space: &Space) -> Result<Actor, SyncError> {
        self.actors
            .get(space)
            .copied()
            .ok_or_else(|| SyncError::NoActor(space.clone()))
    }

    fn load(&self, id: DocumentId) -> Result<(StoredDoc, AutoCommit), SyncError> {
        let stored = self.store.load(id)?.ok_or(SyncError::NotFound(id))?;
        let doc = with_actor(
            AutoCommit::load(&stored.bytes).map_err(format_err)?,
            stored.actor,
        )?;
        Ok((stored, doc))
    }

    /// Whether the document exists on this device.
    ///
    /// # Errors
    /// When the store fails.
    pub fn exists(&self, id: DocumentId) -> Result<bool, SyncError> {
        Ok(self.store.load(id)?.is_some())
    }

    /// Commit the open transaction, put the change into the outbox, save the document.
    fn commit(
        &mut self,
        id: DocumentId,
        mut stored: StoredDoc,
        mut doc: AutoCommit,
        at: Timestamp,
    ) -> Result<Option<ChangeHash>, SyncError> {
        let mut options = CommitOptions::default().with_time(at.as_second());
        if stored.bytes.is_empty() {
            // The first change names its document. Without it, two documents created in the same
            // second with the same fields have the same change hash, and the second one would
            // count as sent already.
            options = options.with_message(id.to_string());
        }
        if doc.commit_with(options).is_none() {
            return Ok(None);
        }
        let change = doc
            .get_last_local_change()
            .ok_or_else(|| SyncError::Format("no local change after commit".into()))?;
        let hash = to_hash(change.hash());
        let sealed = SealedChange {
            document: id,
            hash,
            format: FORMAT.to_owned(),
            bytes: change.raw_bytes().to_vec(),
        };
        self.store.record_change(&stored.space, &sealed, at)?;
        stored.bytes = doc.save();
        self.store.save(id, &stored)?;
        Ok(Some(hash))
    }

    /// Create a document with kind, schema major and first fields. The change goes into the
    /// outbox of the space.
    ///
    /// # Errors
    /// [`SyncError::Exists`], [`SyncError::NoActor`], store errors.
    pub fn create(
        &mut self,
        space: &Space,
        kind: &str,
        schema: i64,
        id: DocumentId,
        edits: &[Edit],
        at: Timestamp,
    ) -> Result<ChangeHash, SyncError> {
        if self.exists(id)? {
            return Err(SyncError::Exists(id));
        }
        let actor = self.actor(space)?;
        let mut doc = with_actor(AutoCommit::new(), actor)?;
        doc.put(ROOT, KIND_FIELD, kind).map_err(format_err)?;
        doc.put(ROOT, SCHEMA_FIELD, schema).map_err(format_err)?;
        apply_edits(&mut doc, edits)?;
        let stored = StoredDoc {
            space: space.clone(),
            kind: kind.to_owned(),
            schema,
            actor,
            bytes: Vec::new(),
        };
        self.commit(id, stored, doc, at)?
            .ok_or_else(|| SyncError::Format("empty create".into()))
    }

    /// Change fields of a document. `None` when nothing differs (no change is made).
    ///
    /// # Errors
    /// [`SyncError::NotFound`], store errors.
    pub fn edit(
        &mut self,
        id: DocumentId,
        edits: &[Edit],
        at: Timestamp,
    ) -> Result<Option<ChangeHash>, SyncError> {
        let (stored, mut doc) = self.load(id)?;
        if !apply_edits(&mut doc, edits)? {
            return Ok(None);
        }
        self.commit(id, stored, doc, at)
    }

    /// Read a document.
    ///
    /// # Errors
    /// [`SyncError::NotFound`], store errors.
    pub fn view(&self, id: DocumentId) -> Result<DocView, SyncError> {
        let (stored, mut doc) = self.load(id)?;
        let heads = sorted_heads(&mut doc);
        Ok(DocView {
            id,
            space: stored.space,
            doc,
            heads,
        })
    }

    /// Read a document as it was at the given heads (e.g. the heads written into an export),
    /// to compare an import against the state it was made from.
    ///
    /// # Errors
    /// [`SyncError::NotFound`], [`SyncError::Format`] for unknown heads, store errors.
    pub fn view_at(&self, id: DocumentId, heads: &[ChangeHash]) -> Result<DocView, SyncError> {
        let (stored, mut doc) = self.load(id)?;
        let at: Vec<automerge::ChangeHash> =
            heads.iter().map(|h| automerge::ChangeHash(h.0)).collect();
        let mut past = doc.fork_at(at).map_err(format_err)?;
        let heads = sorted_heads(&mut past);
        Ok(DocView {
            id,
            space: stored.space,
            doc: past,
            heads,
        })
    }

    /// The next bundle of pending changes for a space (sealed).
    ///
    /// # Errors
    /// Store errors.
    pub fn next_bundle(
        &self,
        space: &Space,
        max: usize,
        id: BundleId,
    ) -> Result<Option<Bundle>, SyncError> {
        Ok(envelope::next_bundle(
            &self.store,
            space,
            max,
            &self.seal,
            id,
        )?)
    }

    /// Record the relay's receipt; returns rejections (Teams) to hand to [`Replica::discard_local`].
    ///
    /// # Errors
    /// Store errors.
    pub fn acknowledge(&mut self, receipt: &Receipt) -> Result<Vec<Rejection>, SyncError> {
        Ok(envelope::acknowledge(&mut self.store, receipt)?)
    }

    /// The pull cursor of a space.
    ///
    /// # Errors
    /// Store errors.
    pub fn cursor(&self, space: &Space) -> Result<Cursor, SyncError> {
        Ok(self.store.cursor(space)?)
    }

    /// Apply changes pulled from the relay, then record the cursor. Changes may come in any
    /// order and more than once; changes whose predecessors are missing are held, not dropped.
    ///
    /// # Errors
    /// Seal, format and store errors; then the cursor is not advanced.
    pub fn apply(&mut self, pulled: &Pulled, at: Timestamp) -> Result<Applied, SyncError> {
        let opened = envelope::open_pulled(pulled, &self.seal)?;
        let purged: BTreeSet<DocumentId> = pulled.purged.iter().map(|t| t.document).collect();
        let mut by_doc: BTreeMap<DocumentId, Vec<Vec<u8>>> = BTreeMap::new();
        for c in opened {
            if !purged.contains(&c.document) {
                by_doc.entry(c.document).or_default().push(c.bytes);
            }
        }
        let mut documents = Vec::new();
        for (id, bytes) in by_doc {
            let changes = bytes
                .into_iter()
                .map(|b| Change::from_bytes(b).map_err(format_err))
                .collect::<Result<Vec<_>, _>>()?;
            if let Some(dc) = self.apply_changes(&pulled.space, id, changes)? {
                documents.push(dc);
            }
        }
        if !purged.is_empty() {
            let unsent = self.store.pending(&pulled.space, usize::MAX)?;
            for &id in &purged {
                let hashes: Vec<ChangeHash> = unsent
                    .iter()
                    .filter(|c| c.document == id)
                    .map(|c| c.hash)
                    .collect();
                if !hashes.is_empty() {
                    self.store.record_discard(&Discard {
                        document: id,
                        hashes,
                        at,
                    })?;
                }
                self.store.forget(id)?;
            }
        }
        let cursor = envelope::record_pulled(&mut self.store, pulled, at)?;
        Ok(Applied {
            documents,
            purged: purged.into_iter().collect(),
            cursor,
        })
    }

    fn apply_changes(
        &mut self,
        space: &Space,
        id: DocumentId,
        incoming: Vec<Change>,
    ) -> Result<Option<DocChange>, SyncError> {
        let existing = self.store.load(id)?;
        let created = existing.is_none();
        let (mut stored, mut doc) = if let Some(stored) = existing {
            if &stored.space != space {
                return Err(SyncError::SpaceMismatch(id));
            }
            let doc = with_actor(
                AutoCommit::load(&stored.bytes).map_err(format_err)?,
                stored.actor,
            )?;
            (stored, doc)
        } else {
            let actor = self.actor(space)?;
            let stored = StoredDoc {
                space: space.clone(),
                kind: String::new(),
                schema: 0,
                actor,
                bytes: Vec::new(),
            };
            (stored, with_actor(AutoCommit::new(), actor)?)
        };
        doc.update_diff_cursor();
        let mut all = incoming;
        for held in self.store.held(id)? {
            all.push(Change::from_bytes(held).map_err(format_err)?);
        }
        let hashes: Vec<(automerge::ChangeHash, Vec<u8>)> = all
            .iter()
            .map(|c| (c.hash(), c.raw_bytes().to_vec()))
            .collect();
        doc.apply_changes(all).map_err(format_err)?;
        for (hash, raw) in hashes {
            if doc.get_change_by_hash(&hash).is_none() {
                self.store.record_held(id, &raw)?;
            }
        }
        let patches = doc.diff_incremental();
        let (changed, mut conflicted) = touched(&patches);
        for f in &changed {
            if doc.get_all(ROOT, f.as_str()).map_err(format_err)?.len() > 1 {
                conflicted.insert(f.clone());
            }
        }
        if doc.get_heads().is_empty() {
            // Everything held: nothing to save yet.
            return Ok(None);
        }
        stored.kind = read_str(&doc, KIND_FIELD).unwrap_or_default();
        stored.schema = read_int(&doc, SCHEMA_FIELD).unwrap_or_default();
        stored.bytes = doc.save();
        self.store.save(id, &stored)?;
        if changed.is_empty() && conflicted.is_empty() {
            return Ok(None);
        }
        Ok(Some(DocChange {
            id,
            kind: stored.kind,
            created,
            changed: changed.into_iter().collect(),
            conflicted: conflicted.into_iter().collect(),
        }))
    }

    /// The whole document as one sealed snapshot (full history), e.g. to upload when the
    /// server may not read.
    ///
    /// # Errors
    /// [`SyncError::NotFound`], store errors.
    pub fn snapshot(&self, id: DocumentId) -> Result<Vec<u8>, SyncError> {
        let (stored, mut doc) = self.load(id)?;
        Ok(self.seal.seal(&stored.space, &doc.save()))
    }

    /// Merge a sealed snapshot into the local document (or create it).
    ///
    /// # Errors
    /// Seal, format and store errors.
    pub fn apply_snapshot(
        &mut self,
        space: &Space,
        id: DocumentId,
        sealed: &[u8],
    ) -> Result<Option<DocChange>, SyncError> {
        let plain = self.seal.open(space, sealed)?;
        let mut snap = AutoCommit::load(&plain).map_err(format_err)?;
        let changes = snap.get_changes(&[]);
        self.apply_changes(space, id, changes)
    }

    /// The server (Teams) rejected the local version: replace it by the server's sealed
    /// snapshot, mark the document's unsent changes as discarded and write from now on with
    /// `fresh_actor` (the dropped changes used sequence numbers of the old one). Returns the
    /// fields that differ between the dropped and the server version, for display.
    ///
    /// # Errors
    /// [`SyncError::NotFound`], seal, format and store errors.
    pub fn discard_local(
        &mut self,
        id: DocumentId,
        server_snapshot: &[u8],
        fresh_actor: Actor,
        at: Timestamp,
    ) -> Result<Vec<String>, SyncError> {
        let local = self.view(id)?;
        let plain = self.seal.open(local.space(), server_snapshot)?;
        let mut server = with_actor(AutoCommit::load(&plain).map_err(format_err)?, fresh_actor)?;
        let heads = sorted_heads(&mut server);
        let server_view = DocView {
            id,
            space: local.space().clone(),
            doc: server,
            heads,
        };
        let mut fields: BTreeSet<String> = local.fields().into_iter().collect();
        fields.extend(server_view.fields());
        let differing: Vec<String> = fields
            .into_iter()
            .filter(|f| local.render(f) != server_view.render(f))
            .collect();
        let hashes: Vec<ChangeHash> = self
            .store
            .pending(local.space(), usize::MAX)?
            .into_iter()
            .filter(|c| c.document == id)
            .map(|c| c.hash)
            .collect();
        self.store.record_discard(&Discard {
            document: id,
            hashes,
            at,
        })?;
        let mut doc = server_view.doc;
        let stored = StoredDoc {
            space: local.space().clone(),
            kind: read_str(&doc, KIND_FIELD).unwrap_or_default(),
            schema: read_int(&doc, SCHEMA_FIELD).unwrap_or_default(),
            actor: fresh_actor,
            bytes: doc.save(),
        };
        self.store.save(id, &stored)?;
        Ok(differing)
    }
}
