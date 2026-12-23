//! Taking the records of `local` into the first Personal space (feature `doc`).

#![cfg(feature = "doc")]
#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

use std::collections::BTreeMap;

use hive_sync::doc::{
    Actor, AdoptError, Adoption, DocStore, DocView, Edit, KeepIds, MemoryStore, Rekey, RekeyError,
    Replica, StoredDoc, Value,
};
use hive_sync::envelope::{
    BundleId, BundleLimits, ChangeHash, Cursor, DeviceId, Discard, DocumentId, MemoryRelay, NoSeal,
    OutboxStore, Receipt, Relay, Remote, SealedChange, Space, StoreError,
};
use jiff::Timestamp;

const LOCAL_ACTOR: Actor = Actor([1; 16]);
const NEW_ACTOR: Actor = Actor([2; 16]);

fn at(s: i64) -> Timestamp {
    Timestamp::from_second(1_766_000_000 + s).unwrap()
}

fn remote(server: &str) -> Remote {
    Remote::primary(server.parse().unwrap())
}

fn personal() -> Space {
    Space::Personal(remote("hive.example"))
}

fn id(n: u8) -> DocumentId {
    DocumentId::new(at(i64::from(n)), [n; 10])
}

fn s(v: &str) -> Value {
    Value::Str(v.to_owned())
}

/// A module whose ids hang on a key: every `card` moves to the id 100 higher; `ref` names one.
struct Cards;

impl Rekey for Cards {
    fn kinds(&self) -> &[&str] {
        &["card"]
    }
    fn new_id(&self, view: &DocView) -> Result<Option<DocumentId>, RekeyError> {
        Ok(view
            .value("n")
            .and_then(|v| v.as_int())
            .map(|n| id(u8::try_from(n).unwrap() + 100)))
    }
    fn rewrite(
        &self,
        view: &DocView,
        moved: &BTreeMap<DocumentId, DocumentId>,
    ) -> Result<Vec<Edit>, RekeyError> {
        let target = view
            .value("ref")
            .and_then(|v| v.as_str().and_then(|t| t.parse::<DocumentId>().ok()));
        Ok(target
            .and_then(|t| moved.get(&t))
            .map(|new| Edit::set("ref", s(&new.to_string())))
            .into_iter()
            .collect())
    }
}

const NOTES: KeepIds = KeepIds(&["note"]);

/// A device that worked alone: a note with two edits, card 1, and card 2 that names card 1.
fn fill<S: DocStore + OutboxStore>(store: S) -> Replica<S, NoSeal> {
    let mut d = Replica::new(store, NoSeal).with_actor(Space::Local, LOCAL_ACTOR);
    d.create(
        &Space::Local,
        "note",
        1,
        id(9),
        &[Edit::set("title", s("a"))],
        at(1),
    )
    .unwrap();
    d.edit(id(9), &[Edit::set("title", s("b"))], at(2)).unwrap();
    d.create(
        &Space::Local,
        "card",
        1,
        id(1),
        &[Edit::set("n", Value::Int(1))],
        at(3),
    )
    .unwrap();
    let edits = [
        Edit::set("n", Value::Int(2)),
        Edit::set("ref", s(&id(1).to_string())),
    ];
    d.create(&Space::Local, "card", 1, id(2), &edits, at(4))
        .unwrap();
    d
}

fn alone() -> Replica<MemoryStore, NoSeal> {
    fill(MemoryStore::new())
}

#[test]
fn everything_of_local_arrives_on_another_device() {
    let mut desk = alone();
    let adopted = desk
        .adopt_local(&personal(), NEW_ACTOR, &[&NOTES, &Cards], at(10))
        .unwrap();
    assert_eq!(adopted.documents, 3);
    assert_eq!(adopted.moved, [(id(1), id(101)), (id(2), id(102))].into());
    assert_eq!(adopted.not_moved, []);
    assert_eq!(desk.store().documents(&Space::Local).unwrap(), []);
    assert_eq!(desk.store().pending(&Space::Local, 99).unwrap(), []);
    // The device goes on writing, with the new actor.
    desk.edit(id(9), &[Edit::set("title", s("c"))], at(11))
        .unwrap()
        .unwrap();
    assert_eq!(desk.store().load(id(9)).unwrap().unwrap().actor, NEW_ACTOR);

    let mut relay = MemoryRelay::new();
    let limits = BundleLimits::default();
    while let Some(b) = desk
        .next_bundle(&personal(), &limits, BundleId::new(at(12), [1; 10]))
        .unwrap()
    {
        let receipt = Relay::accept(&mut relay, &DeviceId("desk".into()), &b, at(13)).unwrap();
        desk.acknowledge(&receipt).unwrap();
    }
    let mut phone = Replica::new(MemoryStore::new(), NoSeal).with_actor(personal(), Actor([3; 16]));
    phone
        .apply(
            &Relay::since(&relay, &personal(), Cursor::START, 99).unwrap(),
            at(14),
        )
        .unwrap();
    let ids = [id(9), id(101), id(102)];
    assert_eq!(phone.store().documents(&personal()).unwrap().len(), 3);
    for i in ids {
        assert_eq!(
            phone.view(i).unwrap().heads(),
            desk.view(i).unwrap().heads()
        );
    }
    assert_eq!(phone.view(id(9)).unwrap().value("title"), Some(s("c")));
    assert_eq!(
        phone.view(id(102)).unwrap().value("ref"),
        Some(s(&id(101).to_string()))
    );
    assert!(!desk.exists(id(1)).unwrap());
}

/// A store whose n-th write fails. Its transaction is the one of [`MemoryStore`]: everything
/// written through it before the failure is taken back, anything written outside would stay.
#[derive(Clone)]
struct Failing {
    inner: MemoryStore,
    writes_left: Option<u32>,
}

#[derive(Debug, thiserror::Error)]
#[error("disk full")]
struct DiskFull;

impl Failing {
    fn write(&mut self) -> Result<&mut MemoryStore, StoreError> {
        match &mut self.writes_left {
            Some(0) => return Err(StoreError::new(DiskFull)),
            Some(n) => *n -= 1,
            None => {}
        }
        Ok(&mut self.inner)
    }
}

impl DocStore for Failing {
    fn load(&self, id: DocumentId) -> Result<Option<StoredDoc>, StoreError> {
        self.inner.load(id)
    }
    fn save(&mut self, id: DocumentId, doc: &StoredDoc) -> Result<(), StoreError> {
        self.write()?.save(id, doc)
    }
    fn record_held(&mut self, id: DocumentId, change: &[u8]) -> Result<(), StoreError> {
        self.write()?.record_held(id, change)
    }
    fn held(&self, id: DocumentId) -> Result<Vec<Vec<u8>>, StoreError> {
        self.inner.held(id)
    }
    fn forget(&mut self, id: DocumentId) -> Result<(), StoreError> {
        self.write()?.forget(id)
    }
    fn documents(&self, space: &Space) -> Result<Vec<DocumentId>, StoreError> {
        self.inner.documents(space)
    }
    fn atomically<R, E: From<StoreError>>(
        &mut self,
        work: impl FnOnce(&mut Self) -> Result<R, E>,
    ) -> Result<R, E> {
        let before = self.inner.clone();
        let result = work(self);
        if result.is_err() {
            self.inner = before;
        }
        result
    }
    fn record_adoption(&mut self, adoption: &Adoption) -> Result<(), StoreError> {
        self.write()?.record_adoption(adoption)
    }
    fn adoption(&self) -> Result<Option<Adoption>, StoreError> {
        self.inner.adoption()
    }
}

impl OutboxStore for Failing {
    fn record_change(
        &mut self,
        space: &Space,
        change: &SealedChange,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        self.write()?.record_change(space, change, at)
    }
    fn record_receipt(&mut self, receipt: &Receipt) -> Result<(), StoreError> {
        self.write()?.record_receipt(receipt)
    }
    fn record_discard(&mut self, discard: &Discard) -> Result<(), StoreError> {
        self.write()?.record_discard(discard)
    }
    fn record_cursor(
        &mut self,
        space: &Space,
        cursor: Cursor,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        self.write()?.record_cursor(space, cursor, at)
    }
    fn pending(&self, space: &Space, max: usize) -> Result<Vec<SealedChange>, StoreError> {
        self.inner.pending(space, max)
    }
    fn is_acknowledged(&self, space: &Space, hash: &ChangeHash) -> Result<bool, StoreError> {
        self.inner.is_acknowledged(space, hash)
    }
    fn cursor(&self, space: &Space) -> Result<Cursor, StoreError> {
        self.inner.cursor(space)
    }
    fn was_synced(&self, space: &Space) -> Result<bool, StoreError> {
        self.inner.was_synced(space)
    }
}

#[test]
fn a_failure_at_any_write_leaves_everything_in_local() {
    let filled = alone().store().clone();
    let mut failures = 0;
    loop {
        // The same device every time, with a store that fails at write `failures`.
        let mut d = Replica::new(
            Failing {
                inner: filled.clone(),
                writes_left: Some(failures),
            },
            NoSeal,
        )
        .with_actor(Space::Local, LOCAL_ACTOR);
        match d.adopt_local(&personal(), NEW_ACTOR, &[&NOTES, &Cards], at(10)) {
            Ok(adopted) => {
                assert_eq!(adopted.documents, 3);
                break;
            }
            Err(e) => assert!(e.to_string().contains("disk full"), "{e}"),
        }
        assert_eq!(
            d.store().inner,
            filled,
            "after a failure at write {failures}"
        );
        failures += 1;
    }
    // 3 discards, 5 changes (one more for the rewritten reference), 3 saves, 2 forgets, the
    // adoption itself.
    assert_eq!(failures, 14);
}

#[test]
fn it_happens_once() {
    let mut d = alone();
    d.adopt_local(&personal(), NEW_ACTOR, &[&NOTES, &Cards], at(10))
        .unwrap();
    d.create(&Space::Local, "note", 1, id(50), &[], at(11))
        .unwrap();
    let other = Space::Personal(remote("other.example"));
    for to in [personal(), other] {
        match d.adopt_local(&to, Actor([4; 16]), &[&NOTES, &Cards], at(12)) {
            Err(AdoptError::AlreadyAdopted(space)) => assert_eq!(space, personal()),
            r => panic!("{r:?}"),
        }
    }
}

#[test]
fn only_from_an_unsynced_local_into_an_unused_personal_space() {
    let modules: [&dyn Rekey; 2] = [&NOTES, &Cards];
    let mut d = alone();
    for to in [Space::Local, Space::Teams(remote("acme.example"))] {
        let r = d.adopt_local(&to, NEW_ACTOR, &modules, at(10));
        assert!(matches!(r, Err(AdoptError::NotPersonal(_))), "{to}: {r:?}");
    }
    let r = d.adopt_local(&personal(), LOCAL_ACTOR, &modules, at(10));
    assert!(matches!(r, Err(AdoptError::ActorReused)), "{r:?}");

    // Something of `local` went out, or came in.
    let mut store = d.store().clone();
    store
        .record_cursor(&Space::Local, Cursor(1), at(9))
        .unwrap();
    let r = Replica::new(store, NoSeal).adopt_local(&personal(), NEW_ACTOR, &modules, at(10));
    assert!(matches!(r, Err(AdoptError::LocalWasSynced)), "{r:?}");
    let mut store = d.store().clone();
    store
        .record_receipt(&Receipt {
            bundle: BundleId::new(at(8), [1; 10]),
            space: Space::Local,
            at: at(8),
            accepted: vec![ChangeHash([0; 32])],
            rejected: Vec::new(),
            cursor: Cursor(1),
        })
        .unwrap();
    let r = Replica::new(store, NoSeal).adopt_local(&personal(), NEW_ACTOR, &modules, at(10));
    assert!(matches!(r, Err(AdoptError::LocalWasSynced)), "{r:?}");

    // The connection is in use: a cursor, or a document.
    let mut store = d.store().clone();
    store.record_cursor(&personal(), Cursor(1), at(9)).unwrap();
    let r = Replica::new(store, NoSeal).adopt_local(&personal(), NEW_ACTOR, &modules, at(10));
    assert!(matches!(r, Err(AdoptError::TargetInUse(_))), "{r:?}");
    let mut used = d.with_actor(personal(), Actor([5; 16]));
    used.create(&personal(), "note", 1, id(60), &[], at(9))
        .unwrap();
    let r = used.adopt_local(&personal(), NEW_ACTOR, &modules, at(10));
    assert!(matches!(r, Err(AdoptError::TargetInUse(_))), "{r:?}");
}

#[test]
fn a_kind_no_module_answers_for_stops_it() {
    let mut d = alone();
    let before = d.store().clone();
    match d.adopt_local(&personal(), NEW_ACTOR, &[&NOTES], at(10)) {
        Err(AdoptError::UnknownKind { document, kind }) => {
            assert_eq!((document, kind.as_str()), (id(1), "card"));
        }
        r => panic!("{r:?}"),
    }
    assert_eq!(d.store(), &before);
}

/// Two documents with one derived id: the first moves, the second keeps its own.
#[test]
fn a_taken_id_leaves_the_document_where_it_is() {
    let mut d = alone();
    d.create(
        &Space::Local,
        "card",
        1,
        id(3),
        &[Edit::set("n", Value::Int(1))],
        at(5),
    )
    .unwrap();
    let adopted = d
        .adopt_local(&personal(), NEW_ACTOR, &[&NOTES, &Cards], at(10))
        .unwrap();
    assert_eq!(adopted.documents, 4);
    assert_eq!(adopted.not_moved, [id(3)]);
    assert!(d.exists(id(101)).unwrap() && d.exists(id(3)).unwrap());
    assert_eq!(d.view(id(3)).unwrap().space(), &personal());
}
