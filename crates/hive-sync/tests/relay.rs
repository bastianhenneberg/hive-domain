//! Relay for a server (0.5): pure decisions, batch store, bytes on the wire, spaces with an id,
//! rejection codes, tombstones, snapshots, bootstrap. Runs with and without the `doc` feature.

#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

use std::collections::HashSet;

use hive_sync::envelope::{
    Bundle, BundleId, ChangeHash, Cursor, DeviceId, DocumentId, MemoryRelay, Pulled,
    PulledTombstone, RejectReason, Rejection, Relay, RelayStore, Remote, SealedChange, ServerName,
    Snapshot, SnapshotError, Space, SpaceId,
};
use jiff::Timestamp;
use uuid::Uuid;

fn at(s: i64) -> Timestamp {
    Timestamp::from_second(1_766_000_000 + s).unwrap()
}

fn doc(n: u8) -> DocumentId {
    DocumentId::new(at(i64::from(n)), [n; 10])
}

fn change(document: DocumentId, n: u16) -> SealedChange {
    let mut hash = [0u8; 32];
    hash[..2].copy_from_slice(&n.to_be_bytes());
    SealedChange {
        document,
        hash: ChangeHash(hash),
        format: "opaque-1".into(),
        bytes: format!("payload {n}").into_bytes(),
    }
}

fn server() -> ServerName {
    "hive.example".parse().unwrap()
}

fn space_id(n: u8) -> SpaceId {
    SpaceId::from(Uuid::from_bytes([n; 16]))
}

fn space() -> Space {
    Space::Personal(Remote::new(server(), space_id(1)))
}

fn bundle(n: u8, changes: Vec<SealedChange>) -> Bundle {
    Bundle {
        id: BundleId::new(at(100), [n; 10]),
        space: space(),
        changes,
    }
}

fn desk() -> DeviceId {
    DeviceId("desk".into())
}

/// R1: what a server computes from its own queries equals what `accept` does over a store.
#[test]
fn prepare_matches_accept() {
    let (a, b) = (doc(1), doc(2));
    let mut relay = MemoryRelay::new();
    Relay::accept(&mut relay, &desk(), &bundle(1, vec![change(a, 1)]), at(1)).unwrap();
    Relay::purge(&mut relay, &space(), &[b], at(2)).unwrap();
    let next = bundle(
        2,
        vec![change(a, 1), change(a, 2), change(a, 2), change(b, 3)],
    );

    let known = relay.known(&space(), &next.hashes()).unwrap();
    let purged = relay.purged(&space(), &[a, b]).unwrap();
    let prepared = Relay::prepare(&next, &known, &purged, |_| None);
    assert_eq!(prepared.to_append, vec![&next.changes[1]], "new and once");
    let head = relay.head(&space()).unwrap();
    let expected = prepared.receipt(&next, at(3), Cursor(head.0 + 1));

    let receipt = Relay::accept(&mut relay, &desk(), &next, at(3)).unwrap();
    assert_eq!(receipt, expected);
    assert_eq!(
        receipt.rejected,
        vec![Rejection {
            document: b,
            hashes: vec![change(b, 3).hash],
            reason: RejectReason::Purged,
        }]
    );
}

/// R2: one write per bundle, however large; nothing written for a bundle already stored.
#[test]
fn one_append_per_bundle() {
    let d = doc(1);
    let mut relay = MemoryRelay::new();
    let big = bundle(1, (1..=200).map(|n| change(d, n)).collect());
    Relay::accept(&mut relay, &desk(), &big, at(1)).unwrap();
    assert_eq!(relay.calls(), ["append_all"]);
    Relay::accept(&mut relay, &desk(), &big, at(2)).unwrap();
    assert_eq!(
        relay.calls(),
        ["append_all"],
        "a resent bundle writes nothing"
    );
    assert_eq!(relay.head(&space()).unwrap(), Cursor(200));
}

/// B1: bytes are base64 in JSON (a third larger, not four times).
#[test]
fn bytes_are_base64_in_json() {
    let mut c = change(doc(1), 1);
    c.bytes = b"hello".to_vec();
    let json = serde_json::to_value(&c).unwrap();
    assert_eq!(json["bytes"], "aGVsbG8=");
    let back: SealedChange = serde_json::from_value(json).unwrap();
    assert_eq!(back, c);
    let all: Vec<u8> = (0..=255).collect();
    c.bytes.clone_from(&all);
    let text = serde_json::to_string(&c).unwrap();
    assert_eq!(
        serde_json::from_str::<SealedChange>(&text).unwrap().bytes,
        all
    );
}

/// B2: a change written by 0.4 (bytes as a list of numbers) still reads.
#[test]
fn bytes_from_before_still_read() {
    let d = doc(1);
    let old = format!(
        r#"{{"document":"{d}","hash":"{}","format":"opaque-1","bytes":[104,105]}}"#,
        change(d, 1).hash
    );
    let c: SealedChange = serde_json::from_str(&old).unwrap();
    assert_eq!(c.bytes, b"hi");
    let broken = old.replace("[104,105]", r#""not base64!""#);
    assert!(serde_json::from_str::<SealedChange>(&broken).is_err());
}

/// B3: snapshots and bootstraps travel the same way.
#[test]
fn snapshot_serde() {
    let snap = Snapshot {
        document: doc(1),
        up_to: Cursor(7),
        format: "automerge-0.13.0".into(),
        bytes: vec![0, 255, 7],
    };
    let json = serde_json::to_value(&snap).unwrap();
    assert_eq!(json["bytes"], "AP8H");
    assert_eq!(json["up_to"], 7);
    assert_eq!(serde_json::from_value::<Snapshot>(json).unwrap(), snap);
}

/// S1: a space names server and space id, and reads back.
#[test]
fn space_with_id_roundtrip() {
    let id = Uuid::from_bytes([0xab; 16]);
    let text = format!("personal:hive.example:8443/{id}");
    let space: Space = text.parse().unwrap();
    let remote = space.remote().unwrap();
    assert_eq!(remote.server().as_str(), "hive.example:8443");
    assert_eq!(remote.id().uuid(), id);
    assert_eq!(space.to_string(), text);
    let teams = Space::Teams(Remote::new(server(), space_id(2)));
    assert_eq!(teams.to_string().parse::<Space>().unwrap(), teams);
    assert!(teams.server_is_master());
    assert_eq!(serde_json::to_value(&teams).unwrap(), teams.to_string());
    assert_eq!(Space::Local.remote(), None);
}

/// S2: the text of 0.4 (server only) reads as the primary space and writes back unchanged.
#[test]
fn space_without_id_is_primary() {
    let space: Space = "personal:hive.example".parse().unwrap();
    assert_eq!(space, Space::Personal(Remote::primary(server())));
    assert_eq!(space.remote().unwrap().id(), SpaceId::PRIMARY);
    assert_eq!(space.to_string(), "personal:hive.example");
    assert_ne!(space, self::space(), "the primary is not just any space");
}

/// S3: what does not name one space is refused.
#[test]
fn space_refuses_bad_forms() {
    let nil = Uuid::nil();
    for bad in [
        "personal:/".to_owned(),
        "personal:hive.example/".to_owned(),
        "personal:hive.example/not-a-uuid".to_owned(),
        format!("personal:hive.example/{nil}"),
        format!("personal:a b/{}", Uuid::from_bytes([1; 16])),
        format!("teams:x/y/{}", Uuid::from_bytes([1; 16])),
        format!("personal:{}", "h".repeat(254)),
        "personal:\u{202e}x".to_owned(),
    ] {
        assert!(bad.parse::<Space>().is_err(), "{bad:?} must not parse");
    }
    assert!("a/b".parse::<ServerName>().is_err());
    assert!("h".repeat(253).parse::<ServerName>().is_ok());
}

/// J1: refusals travel as codes.
#[test]
fn reject_reason_codes() {
    for (reason, code) in [
        (RejectReason::Purged, "purged"),
        (RejectReason::Forbidden, "forbidden"),
    ] {
        assert_eq!(serde_json::to_value(&reason).unwrap(), code);
        assert_eq!(
            serde_json::from_value::<RejectReason>(code.into()).unwrap(),
            reason
        );
        assert_eq!(reason.to_string(), code);
    }
}

/// J2: the free text of 0.4 still reads, as `Other`.
#[test]
fn reject_reason_from_before() {
    let old = r#""archived by the team lead""#;
    let reason: RejectReason = serde_json::from_str(old).unwrap();
    assert_eq!(
        reason,
        RejectReason::Other("archived by the team lead".into())
    );
    assert_eq!(serde_json::to_string(&reason).unwrap(), old);
}

/// P1: purging appends a tombstone with its own cursor and drops the document's bytes.
#[test]
fn purge_appends_tombstone_and_forgets() {
    let (a, b) = (doc(1), doc(2));
    let mut relay = MemoryRelay::new();
    Relay::accept(
        &mut relay,
        &desk(),
        &bundle(1, vec![change(a, 1), change(b, 2), change(a, 3)]),
        at(1),
    )
    .unwrap();
    let head = Relay::purge(&mut relay, &space(), &[a], at(5)).unwrap();
    assert_eq!(head, Cursor(4), "the tombstone takes the next cursor");
    assert_eq!(relay.len(&space()), 1, "only b's change is left");
    assert!(
        relay
            .known(&space(), &[change(a, 1).hash])
            .unwrap()
            .is_empty()
    );
    let pulled = Relay::since(&relay, &space(), Cursor::START, 10).unwrap();
    assert_eq!(pulled.changes.len(), 1);
    assert_eq!(
        pulled.purged,
        vec![PulledTombstone {
            cursor: Cursor(4),
            document: a,
            at: at(5),
        }]
    );
    assert_eq!(pulled.next, Cursor(4));
}

/// P2: a device that was offline sends changes of a purged document: refused, nothing stored.
#[test]
fn changes_of_purged_document_are_refused() {
    let a = doc(1);
    let mut relay = MemoryRelay::new();
    Relay::accept(&mut relay, &desk(), &bundle(1, vec![change(a, 1)]), at(1)).unwrap();
    Relay::purge(&mut relay, &space(), &[a], at(2)).unwrap();
    let late = bundle(2, vec![change(a, 1), change(a, 9)]);
    let receipt = Relay::accept(&mut relay, &DeviceId("phone".into()), &late, at(3)).unwrap();
    assert_eq!(receipt.accepted, Vec::<ChangeHash>::new());
    assert_eq!(receipt.rejected.len(), 1);
    assert_eq!(receipt.rejected[0].reason, RejectReason::Purged);
    assert_eq!(receipt.rejected[0].hashes.len(), 2);
    assert!(relay.is_empty(&space()));
}

/// P3: changes and tombstones come in one cursor order, paged by the same limit.
#[test]
fn since_mixes_changes_and_tombstones() {
    let (a, b) = (doc(1), doc(2));
    let mut relay = MemoryRelay::new();
    Relay::accept(&mut relay, &desk(), &bundle(1, vec![change(a, 1)]), at(1)).unwrap();
    Relay::accept(&mut relay, &desk(), &bundle(2, vec![change(b, 2)]), at(1)).unwrap();
    Relay::purge(&mut relay, &space(), &[a], at(2)).unwrap(); // cursor 3
    Relay::accept(&mut relay, &desk(), &bundle(3, vec![change(b, 4)]), at(3)).unwrap();
    let first = Relay::since(&relay, &space(), Cursor::START, 2).unwrap();
    assert_eq!(
        (
            first.changes.len(),
            first.purged.len(),
            first.next,
            first.more
        ),
        (1, 1, Cursor(3), true),
        "a's change is gone; b's change and a's tombstone"
    );
    let rest = Relay::since(&relay, &space(), first.next, 2).unwrap();
    assert_eq!(
        (rest.changes.len(), rest.next, rest.more),
        (1, Cursor(4), false)
    );
}

/// P4: an answer of 0.4 has no `purged`; it still reads.
#[test]
fn pulled_from_before_reads() {
    let old = r#"{"space":"local","changes":[],"next":4,"more":false}"#;
    let pulled: Pulled = serde_json::from_str(old).unwrap();
    assert_eq!(pulled.purged, Vec::new());
    assert_eq!(pulled.next, Cursor(4));
}

/// P5: purging twice is purging once.
#[test]
fn purge_twice_is_once() {
    let a = doc(1);
    let mut relay = MemoryRelay::new();
    Relay::accept(&mut relay, &desk(), &bundle(1, vec![change(a, 1)]), at(1)).unwrap();
    let once = Relay::purge(&mut relay, &space(), &[a, a], at(2)).unwrap();
    let twice = Relay::purge(&mut relay, &space(), &[a], at(3)).unwrap();
    assert_eq!(once, twice);
    let pulled = Relay::since(&relay, &space(), Cursor::START, 10).unwrap();
    assert_eq!(pulled.purged.len(), 1);
    assert_eq!(relay.calls(), ["append_all", "append_tombstones", "forget"]);
}

/// N1: a snapshot beyond the space's end or of a purged document is refused.
#[test]
fn snapshot_refusals() {
    let (a, b) = (doc(1), doc(2));
    let mut relay = MemoryRelay::new();
    Relay::accept(
        &mut relay,
        &desk(),
        &bundle(1, vec![change(a, 1), change(b, 2)]),
        at(1),
    )
    .unwrap();
    let snap = |document, up_to| Snapshot {
        document,
        up_to: Cursor(up_to),
        format: "opaque-1".into(),
        bytes: vec![1],
    };
    assert!(matches!(
        Relay::put_snapshot(&mut relay, &space(), &snap(a, 3)),
        Err(SnapshotError::Ahead { .. })
    ));
    Relay::put_snapshot(&mut relay, &space(), &snap(a, 2)).unwrap();
    Relay::purge(&mut relay, &space(), &[b], at(2)).unwrap();
    assert!(matches!(
        Relay::put_snapshot(&mut relay, &space(), &snap(b, 2)),
        Err(SnapshotError::Purged(d)) if d == b
    ));
    assert_eq!(relay.snapshot_count(&space()), 1);
    Relay::purge(&mut relay, &space(), &[a], at(3)).unwrap();
    assert_eq!(
        relay.snapshot_count(&space()),
        0,
        "purge drops snapshots too"
    );
}

/// N2: a new device resumes from the lowest cursor any document still needs.
#[test]
fn bootstrap_resume() {
    let (a, b, c) = (doc(1), doc(2), doc(3));
    let mut relay = MemoryRelay::new();
    assert_eq!(
        Relay::bootstrap(&relay, &space()).unwrap().resume,
        Cursor::START
    );
    let all = vec![
        change(a, 1),
        change(a, 2),
        change(b, 3),
        change(c, 4),
        change(a, 5),
    ];
    Relay::accept(&mut relay, &desk(), &bundle(1, all), at(1)).unwrap();
    let snap = |document, up_to| Snapshot {
        document,
        up_to: Cursor(up_to),
        format: "opaque-1".into(),
        bytes: vec![1],
    };
    Relay::put_snapshot(&mut relay, &space(), &snap(a, 4)).unwrap();
    Relay::put_snapshot(&mut relay, &space(), &snap(b, 3)).unwrap();
    let boot = Relay::bootstrap(&relay, &space()).unwrap();
    assert_eq!(
        boot.resume,
        Cursor(3),
        "c has no snapshot: from just before its change 4"
    );
    assert_eq!(boot.snapshots.len(), 2);
    Relay::put_snapshot(&mut relay, &space(), &snap(c, 5)).unwrap();
    Relay::put_snapshot(&mut relay, &space(), &snap(a, 5)).unwrap();
    let boot = Relay::bootstrap(&relay, &space()).unwrap();
    assert_eq!(boot.resume, Cursor(3), "b's snapshot covers up to 3");
    let ups: HashSet<_> = boot
        .snapshots
        .iter()
        .map(|s| (s.document, s.up_to))
        .collect();
    assert!(
        ups.contains(&(a, Cursor(5))),
        "the latest snapshot per document"
    );
}
