//! Taking the records made before there was a server into the first Personal connection.

use std::collections::{BTreeMap, BTreeSet};

use automerge::AutoCommit;
use automerge::transaction::CommitOptions;
use jiff::Timestamp;

use super::replica::{Replica, SyncError, apply_edits, load, outgoing, view_of, with_actor};
use super::store::{Adoption, DocStore, StoredDoc};
use super::value::{Actor, DocView, Edit};
use crate::envelope::{Discard, DocumentId, OutboxStore, Seal, Space, StoreError};

/// What a record module knows about its ids when a space gets another id key: which kinds are
/// its own, whether an id is derived from the key, and where it keeps ids of other records.
///
/// Every kind in the space `local` needs one ([`AdoptError::UnknownKind`] otherwise), so a module
/// with derived ids cannot be forgotten. Modules with random ids use [`KeepIds`].
pub trait Rekey {
    /// The kinds this module answers for.
    fn kinds(&self) -> &[&str];

    /// The id the document has under the key of the new space; `None` when it stays.
    ///
    /// # Errors
    /// When the document cannot be read; the adoption stops.
    fn new_id(&self, view: &DocView) -> Result<Option<DocumentId>, RekeyError>;

    /// Edits that replace whatever depends on the key inside the document: references to moved
    /// documents (`moved`: old id to new id) and derived keys in field names.
    ///
    /// # Errors
    /// When the document cannot be read or written by this version; the adoption stops.
    fn rewrite(
        &self,
        view: &DocView,
        moved: &BTreeMap<DocumentId, DocumentId>,
    ) -> Result<Vec<Edit>, RekeyError>;
}

/// The [`Rekey`] of a module with random ids and no references into modules with derived ones.
#[derive(Clone, Copy, Debug)]
pub struct KeepIds(pub &'static [&'static str]);

impl Rekey for KeepIds {
    fn kinds(&self) -> &[&str] {
        self.0
    }

    fn new_id(&self, _view: &DocView) -> Result<Option<DocumentId>, RekeyError> {
        Ok(None)
    }

    fn rewrite(
        &self,
        _view: &DocView,
        _moved: &BTreeMap<DocumentId, DocumentId>,
    ) -> Result<Vec<Edit>, RekeyError> {
        Ok(Vec::new())
    }
}

/// A module could not answer for a document. Wraps the module's own error.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct RekeyError(Box<dyn std::error::Error + Send + Sync>);

impl RekeyError {
    /// Wrap a module's error.
    pub fn new(e: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self(Box::new(e))
    }
}

/// Why nothing was adopted. The device is as it was before.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AdoptError {
    /// Only a Personal space can take over `local`. Into a team, records are copied one by one.
    #[error("records of this device cannot move to {0}, only to a personal space")]
    NotPersonal(Space),
    /// It happens once per device.
    #[error("the records of this device were taken over by {0} already")]
    AlreadyAdopted(Space),
    /// Receipts or a cursor are recorded for `local`: something left the device.
    #[error("the space local was synced already")]
    LocalWasSynced,
    /// The connection holds documents, unsent changes, receipts or a cursor already.
    #[error("the space {0} is in use on this device already")]
    TargetInUse(Space),
    /// The new space needs an actor of its own.
    #[error("the new space needs an actor of its own")]
    ActorReused,
    /// No [`Rekey`] answers for this kind.
    #[error("no module answers for document {document} of kind {kind:?}")]
    UnknownKind {
        /// The document.
        document: DocumentId,
        /// Its kind.
        kind: String,
    },
    /// A module could not answer for a document.
    #[error("document {document}: {source}")]
    Rekey {
        /// The document.
        document: DocumentId,
        /// Why.
        source: RekeyError,
    },
    /// The documents or the store.
    #[error(transparent)]
    Sync(#[from] SyncError),
}

impl From<StoreError> for AdoptError {
    fn from(e: StoreError) -> Self {
        Self::Sync(e.into())
    }
}

/// What an adoption did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Adopted {
    /// Documents now in the new space.
    pub documents: usize,
    /// Documents that got another id (old to new). References an app keeps outside the documents
    /// (its own tables) have to follow.
    pub moved: BTreeMap<DocumentId, DocumentId>,
    /// Documents that kept their id because the derived one is taken by another document here.
    pub not_moved: Vec<DocumentId>,
}

impl<S: DocStore + OutboxStore, L: Seal> Replica<S, L> {
    /// Move every document of the space `local` into the Personal space `to`, once, before the
    /// first sync with it: ids that hang on the id key are derived again, references follow, and
    /// the whole history of each document waits in the outbox of `to`; what waited in `local` is
    /// discarded. From then on this device writes there with `actor`. If `local` is used again, it
    /// needs a new id key: the old one is now the key of `to`.
    ///
    /// Everything happens inside one [`DocStore::atomically`]: on an error nothing changed. After
    /// it, two devices that met the same address offline are in the ordinary case of one
    /// document changed on two devices.
    ///
    /// The store must be the one of the **first** Personal connection; other connections keep
    /// their own stores and are not visible here.
    ///
    /// # Errors
    /// [`AdoptError`]; then the device is as before.
    pub fn adopt_local(
        &mut self,
        to: &Space,
        actor: Actor,
        modules: &[&dyn Rekey],
        at: Timestamp,
    ) -> Result<Adopted, AdoptError> {
        if !matches!(to, Space::Personal(_)) {
            return Err(AdoptError::NotPersonal(to.clone()));
        }
        if self.actors.get(&Space::Local) == Some(&actor) {
            return Err(AdoptError::ActorReused);
        }
        let adopted = self
            .store
            .atomically(|store| adopt(store, to, actor, modules, at))?;
        self.actors.insert(to.clone(), actor);
        Ok(adopted)
    }
}

fn adopt<S: DocStore + OutboxStore>(
    store: &mut S,
    to: &Space,
    actor: Actor,
    modules: &[&dyn Rekey],
    at: Timestamp,
) -> Result<Adopted, AdoptError> {
    if let Some(earlier) = store.adoption()? {
        return Err(AdoptError::AlreadyAdopted(earlier.to));
    }
    if store.was_synced(&Space::Local)? {
        return Err(AdoptError::LocalWasSynced);
    }
    if store.was_synced(to)?
        || !store.documents(to)?.is_empty()
        || !store.pending(to, 1)?.is_empty()
    {
        return Err(AdoptError::TargetInUse(to.clone()));
    }
    let ids = store.documents(&Space::Local)?;
    let (moved, not_moved) = new_ids(store, &ids, modules)?;
    discard_pending(store, at)?;
    for &id in &ids {
        let (stored, doc) = load(store, id)?;
        if stored.actor == actor {
            return Err(AdoptError::ActorReused);
        }
        let module = module_for(modules, id, &stored.kind)?;
        let view = view_of(id, &stored.space, doc);
        let edits = module
            .rewrite(&view, &moved)
            .map_err(|source| AdoptError::Rekey {
                document: id,
                source,
            })?;
        let new_id = moved.get(&id).copied().unwrap_or(id);
        let doc = with_actor(view.doc, actor)?;
        let target = StoredDoc {
            space: to.clone(),
            actor,
            ..stored
        };
        write_into(store, new_id, target, doc, &edits, at)?;
        if new_id != id {
            store.forget(id)?;
        }
    }
    store.record_adoption(&Adoption { to: to.clone(), at })?;
    Ok(Adopted {
        documents: ids.len(),
        moved,
        not_moved,
    })
}

fn module_for<'a>(
    modules: &[&'a dyn Rekey],
    document: DocumentId,
    kind: &str,
) -> Result<&'a dyn Rekey, AdoptError> {
    modules
        .iter()
        .find(|m| m.kinds().contains(&kind))
        .copied()
        .ok_or_else(|| AdoptError::UnknownKind {
            document,
            kind: kind.to_owned(),
        })
}

type NewIds = (BTreeMap<DocumentId, DocumentId>, Vec<DocumentId>);

/// Old id to new id, and the documents whose new id is taken.
fn new_ids<S: DocStore>(
    store: &S,
    ids: &[DocumentId],
    modules: &[&dyn Rekey],
) -> Result<NewIds, AdoptError> {
    let mut moved = BTreeMap::new();
    let mut taken = BTreeSet::new();
    let mut not_moved = Vec::new();
    for &id in ids {
        let (stored, doc) = load(store, id)?;
        let module = module_for(modules, id, &stored.kind)?;
        let view = view_of(id, &stored.space, doc);
        let new = module
            .new_id(&view)
            .map_err(|source| AdoptError::Rekey {
                document: id,
                source,
            })?
            .filter(|new| *new != id);
        let Some(new) = new else { continue };
        if store.load(new)?.is_some() || !taken.insert(new) {
            not_moved.push(id);
        } else {
            moved.insert(id, new);
        }
    }
    Ok((moved, not_moved))
}

/// Nothing of `local` is to be sent any more, including changes of documents that are gone.
fn discard_pending<S: OutboxStore>(store: &mut S, at: Timestamp) -> Result<(), StoreError> {
    let mut hashes: BTreeMap<DocumentId, Vec<_>> = BTreeMap::new();
    for change in store.pending(&Space::Local, usize::MAX)? {
        hashes.entry(change.document).or_default().push(change.hash);
    }
    for (document, hashes) in hashes {
        store.record_discard(&Discard {
            space: Space::Local,
            document,
            hashes,
            at,
        })?;
    }
    Ok(())
}

/// Save the document as `target` under `id`, with its whole history in the outbox of its space.
fn write_into<S: DocStore + OutboxStore>(
    store: &mut S,
    id: DocumentId,
    mut target: StoredDoc,
    mut doc: AutoCommit,
    edits: &[Edit],
    at: Timestamp,
) -> Result<(), SyncError> {
    if apply_edits(&mut doc, edits)? {
        doc.commit_with(CommitOptions::default().with_time(at.as_second()));
    }
    // Single changes, not one saved document: receivers read them as they are, the relay
    // recognises those it has, and none is larger than when it was made.
    for change in doc.get_changes(&[]) {
        store.record_change(&target.space, &outgoing(id, &change), at)?;
    }
    target.bytes = doc.save();
    store.save(id, &target)?;
    Ok(())
}
