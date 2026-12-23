//! Changes in other formats than ours inside a space (feature `doc`).

#![cfg(feature = "doc")]
#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

use hive_sync::doc::{
    Actor, Edit, FORMAT, HeldBack, MAX_PLAIN_CHANGE, MemoryStore, Replica, SyncError, Value,
};
use hive_sync::envelope::{
    Bootstrap, BundleId, BundleLimits, ChangeHash, Cursor, DocumentId, OutboxStore, Pulled,
    PulledChange, PulledTombstone, Remote, Seal, SealError, SealedChange, Snapshot, Space,
};
use jiff::Timestamp;

/// Opens only what it sealed, like real encryption: bytes of others fail.
#[derive(Clone, Copy)]
struct Marked;

impl Seal for Marked {
    fn seal(&self, space: &Space, plain: &[u8]) -> Vec<u8> {
        [space.to_string().as_bytes(), plain].concat()
    }
    fn open(&self, space: &Space, sealed: &[u8]) -> Result<Vec<u8>, SealError> {
        sealed
            .strip_prefix(space.to_string().as_bytes())
            .map(<[u8]>::to_vec)
            .ok_or(SealError)
    }
}

type Device = Replica<MemoryStore, Marked>;

const NEWER: &str = "automerge-0.14.0";
const FOREIGN: &str = "wabe-record-1";

fn at(s: i64) -> Timestamp {
    Timestamp::from_second(1_766_000_000 + s).unwrap()
}

fn space() -> Space {
    Space::Personal(Remote::primary("hive.example".parse().unwrap()))
}

fn id(n: u8) -> DocumentId {
    DocumentId::new(at(i64::from(n)), [n; 10])
}

fn device(actor: u8) -> Device {
    Replica::new(MemoryStore::new(), Marked).with_actor(space(), Actor([actor; 16]))
}

/// The sealed change that creates document `n`.
fn ours(n: u8) -> SealedChange {
    let mut desk = device(n);
    let edits = [Edit::set("title", Value::Str(format!("doc {n}")))];
    desk.create(&space(), "note", 1, id(n), &edits, at(1))
        .unwrap();
    let limits = BundleLimits::default();
    let bundle = desk
        .next_bundle(&space(), &limits, BundleId::new(at(2), [n; 10]))
        .unwrap()
        .unwrap();
    bundle.changes[0].clone()
}

/// A change of document `n` in another format, with bytes this device can neither open nor read.
fn other(n: u8, format: &str) -> SealedChange {
    SealedChange {
        document: id(n),
        hash: ChangeHash([n; 32]),
        format: format.into(),
        bytes: b"not ours".to_vec(),
    }
}

/// A pull of these changes with cursors from `first` on.
fn pulled(first: u64, changes: Vec<SealedChange>) -> Pulled {
    let changes: Vec<PulledChange> = (first..)
        .zip(changes)
        .map(|(c, change)| PulledChange {
            cursor: Cursor(c),
            change,
        })
        .collect();
    Pulled {
        space: space(),
        next: changes.last().unwrap().cursor,
        changes,
        purged: Vec::new(),
        more: false,
    }
}

fn held(n: u8, cursor: u64) -> HeldBack {
    HeldBack {
        document: id(n),
        format: NEWER.into(),
        cursor: Cursor(cursor),
    }
}

#[test]
fn foreign_formats_are_skipped_counted_and_passed() {
    let mut phone = device(0xbb);
    let pull = pulled(
        1,
        vec![
            other(9, FOREIGN),
            ours(1),
            other(9, FOREIGN),
            other(8, "x"),
            ours(2),
        ],
    );
    let applied = phone.apply(&pull, at(3)).unwrap();
    assert_eq!(applied.documents.len(), 2);
    assert_eq!(
        applied.skipped,
        [(FOREIGN.into(), 2), ("x".into(), 1)].into()
    );
    assert_eq!(applied.held_back, None);
    assert_eq!(applied.cursor, Cursor(5));
    assert_eq!(phone.cursor(&space()).unwrap(), Cursor(5));
    assert!(!phone.exists(id(9)).unwrap());
}

#[test]
fn a_newer_automerge_is_held_back_and_nothing_is_lost() {
    let mut phone = device(0xbb);
    let from_newer = SealedChange {
        format: NEWER.into(),
        ..ours(2)
    };
    let all = vec![
        ours(1),
        other(9, FOREIGN),
        from_newer,
        ours(3),
        other(9, FOREIGN),
    ];
    let applied = phone.apply(&pulled(1, all), at(3)).unwrap();
    assert_eq!(applied.documents.len(), 1);
    assert_eq!(
        applied.skipped,
        [(FOREIGN.into(), 1)].into(),
        "only before it"
    );
    assert_eq!(applied.held_back, Some(held(2, 3)));
    assert_eq!(phone.cursor(&space()).unwrap(), Cursor(2));
    assert!(!phone.exists(id(3)).unwrap());

    // The next pull starts with it: an error, so a loop over `more` ends; nothing moves.
    let mut rest = pulled(3, vec![other(2, NEWER), ours(3)]);
    rest.more = true;
    for _ in 0..2 {
        match phone.apply(&rest, at(4)) {
            Err(SyncError::NewerFormat(h)) => assert_eq!(h, held(2, 3)),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(phone.cursor(&space()).unwrap(), Cursor(2));

    // The updated app reads the same change (here: the same bytes under our own format name).
    let applied = phone
        .apply(&pulled(3, vec![ours(2), ours(3)]), at(5))
        .unwrap();
    assert_eq!(applied.documents.len(), 2);
    assert_eq!(applied.cursor, Cursor(4));
}

/// A tombstone after the held change waits with it; one in the same pull that deletes the very
/// document makes the change irrelevant.
#[test]
fn tombstones_and_held_changes_keep_their_order() {
    let tombstone = |n, cursor| PulledTombstone {
        cursor: Cursor(cursor),
        document: id(n),
        at: at(2),
    };
    let mut phone = device(0xbb);
    phone.apply(&pulled(1, vec![ours(1)]), at(3)).unwrap();
    let mut pull = pulled(2, vec![ours(3), other(2, NEWER)]);
    pull.purged = vec![tombstone(1, 4)];
    pull.next = Cursor(4);
    let applied = phone.apply(&pull, at(4)).unwrap();
    assert_eq!((applied.purged, applied.cursor), (vec![], Cursor(2)));
    assert!(phone.exists(id(1)).unwrap());

    pull.purged = vec![tombstone(1, 4), tombstone(2, 5)];
    pull.next = Cursor(5);
    let applied = phone.apply(&pull, at(5)).unwrap();
    assert_eq!(applied.held_back, None);
    assert_eq!(
        (applied.purged, applied.cursor),
        (vec![id(1), id(2)], Cursor(5))
    );
}

#[test]
fn a_bootstrap_skips_foreign_snapshots_and_refuses_newer_ones() {
    let mut desk = device(1);
    desk.create(&space(), "note", 1, id(1), &[], at(1)).unwrap();
    let snapshot = |n: u8, format: &str, bytes: Vec<u8>| Snapshot {
        document: id(n),
        up_to: Cursor(7),
        format: format.into(),
        bytes,
    };
    let mut boot = Bootstrap {
        space: space(),
        snapshots: vec![
            snapshot(9, FOREIGN, b"not ours".to_vec()),
            snapshot(1, FORMAT, desk.snapshot(id(1)).unwrap()),
        ],
        resume: Cursor(7),
    };
    let mut phone = device(2);
    let applied = phone.apply_bootstrap(&boot).unwrap();
    assert_eq!(applied.documents.len(), 1);
    assert_eq!(applied.skipped, [(FOREIGN.into(), 1)].into());
    assert!(phone.exists(id(1)).unwrap());

    boot.snapshots.push(snapshot(2, NEWER, Vec::new()));
    let mut late = device(3);
    match late.apply_bootstrap(&boot) {
        Err(SyncError::NewerFormat(h)) => assert_eq!(h, held(2, 7)),
        other => panic!("{other:?}"),
    }
    assert!(!late.exists(id(1)).unwrap(), "nothing applied");
}

#[test]
fn an_edit_no_server_takes_is_refused_when_it_is_made() {
    let mut desk = device(1);
    desk.create(&space(), "note", 1, id(1), &[], at(1)).unwrap();
    let before = desk.store().clone();
    let long = |n: usize| {
        let edit = Edit::set("title", Value::Str("x".repeat(n)));
        [edit]
    };
    match desk.edit(id(1), &long(MAX_PLAIN_CHANGE), at(2)) {
        Err(SyncError::ChangeTooLarge { document, bytes }) => {
            assert_eq!(document, id(1));
            assert!(bytes > MAX_PLAIN_CHANGE);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(desk.store(), &before, "nothing written");
    desk.edit(id(1), &long(MAX_PLAIN_CHANGE - 1024), at(3))
        .unwrap()
        .unwrap();
    let limits = BundleLimits::default();
    let bundle = desk
        .next_bundle(&space(), &limits, BundleId::new(at(4), [1; 10]))
        .unwrap()
        .unwrap();
    assert_eq!(
        bundle.changes.len(),
        desk.store().pending(&space(), 9).unwrap().len()
    );
}
