//! Envelope tests. They run with and without the `doc` feature (no Automerge needed).

#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

use hive_sync::envelope::{
    Bundle, BundleError, BundleId, BundleLimits, ChangeHash, Cursor, DeviceId, Discard, DocumentId,
    MemoryOutbox, MemoryRelay, OutboxStore, Pulled, Receipt, RejectReason, Relay, Remote, Seal,
    SealError, SealedChange, Space, acknowledge, next_bundle, open_pulled, record_pulled,
};
use jiff::Timestamp;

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

fn space() -> Space {
    Space::Personal(Remote::primary("hive.example".parse().unwrap()))
}

fn at_most(changes: usize) -> BundleLimits {
    BundleLimits {
        changes,
        ..BundleLimits::default()
    }
}

fn bid(n: u8) -> BundleId {
    BundleId::new(at(100), [n; 10])
}

/// Test seal: XOR, enough to prove the relay never needs the plain bytes.
struct XorSeal;

impl Seal for XorSeal {
    fn seal(&self, _space: &Space, plain: &[u8]) -> Vec<u8> {
        plain.iter().map(|b| b ^ 0x5a).collect()
    }
    fn open(&self, _space: &Space, sealed: &[u8]) -> Result<Vec<u8>, SealError> {
        Ok(sealed.iter().map(|b| b ^ 0x5a).collect())
    }
}

#[test]
fn relay_dedupes_by_hash() {
    let mut relay = MemoryRelay::new();
    let d = doc(1);
    let bundle = Bundle {
        id: bid(1),
        space: space(),
        changes: vec![change(d, 1), change(d, 2), change(d, 1)],
    };
    let first = Relay::accept(&mut relay, &DeviceId("desk".into()), &bundle, at(1)).unwrap();
    let again = Relay::accept(&mut relay, &DeviceId("desk".into()), &bundle, at(2)).unwrap();
    assert_eq!(relay.len(&space()), 2);
    assert_eq!(first.accepted.len(), 3);
    assert_eq!(again.accepted, first.accepted);
    assert_eq!(first.cursor, Cursor(2));
    assert_eq!(again.cursor, Cursor(2));
}

#[test]
fn relay_since_pages_with_limit() {
    let mut relay = MemoryRelay::new();
    let d = doc(1);
    let bundle = Bundle {
        id: bid(1),
        space: space(),
        changes: (1..=5).map(|n| change(d, n)).collect(),
    };
    Relay::accept(&mut relay, &DeviceId("desk".into()), &bundle, at(1)).unwrap();
    let p1 = Relay::since(&relay, &space(), Cursor::START, 2).unwrap();
    assert_eq!((p1.changes.len(), p1.next, p1.more), (2, Cursor(2), true));
    let p2 = Relay::since(&relay, &space(), p1.next, 2).unwrap();
    assert_eq!((p2.changes.len(), p2.next, p2.more), (2, Cursor(4), true));
    let p3 = Relay::since(&relay, &space(), p2.next, 2).unwrap();
    assert_eq!((p3.changes.len(), p3.next, p3.more), (1, Cursor(5), false));
    let p4 = Relay::since(&relay, &space(), p3.next, 2).unwrap();
    assert_eq!((p4.changes.len(), p4.next, p4.more), (0, Cursor(5), false));
    let order: Vec<u64> = [p1, p2, p3]
        .iter()
        .flat_map(|p| p.changes.iter().map(|c| c.cursor.0))
        .collect();
    assert_eq!(order, vec![1, 2, 3, 4, 5]);
}

#[test]
fn bundle_never_exceeds_max() {
    let mut out = MemoryOutbox::new();
    let d = doc(1);
    for n in 0..1203 {
        out.record_change(&space(), &change(d, n), at(1)).unwrap();
    }
    let big = next_bundle(&out, &space(), &at_most(10_000), &XorSeal, bid(1))
        .unwrap()
        .unwrap();
    assert_eq!(big.changes.len(), Bundle::MAX);
    let small = next_bundle(&out, &space(), &at_most(7), &XorSeal, bid(2))
        .unwrap()
        .unwrap();
    assert_eq!(small.changes.len(), 7);
    let none = next_bundle(&out, &Space::Local, &at_most(10), &XorSeal, bid(3)).unwrap();
    assert!(none.is_none());
}

#[test]
fn space_text_roundtrip() {
    for (text, space) in [
        ("local", Space::Local),
        (
            "personal:hive.example",
            Space::Personal(Remote::primary("hive.example".parse().unwrap())),
        ),
        (
            "teams:acme.example",
            Space::Teams(Remote::primary("acme.example".parse().unwrap())),
        ),
    ] {
        assert_eq!(text.parse::<Space>().unwrap(), space);
        assert_eq!(space.to_string(), text);
    }
    for bad in ["", "personal:", "teams", "work:x", "personal:a b", "Local"] {
        assert!(bad.parse::<Space>().is_err(), "{bad} must not parse");
    }
    assert!(Space::Teams(Remote::primary("x".parse().unwrap())).server_is_master());
    assert!(!Space::Personal(Remote::primary("x".parse().unwrap())).server_is_master());
}

#[test]
fn document_id_is_v7_from_given_time() {
    let t1 = Timestamp::from_millisecond(1_766_448_000_123).unwrap();
    let id = DocumentId::new(t1, [7; 10]);
    assert_eq!(id.uuid().get_version_num(), 7);
    let (secs, nanos) = id.uuid().get_timestamp().unwrap().to_unix();
    assert_eq!(
        secs * 1000 + u64::from(nanos / 1_000_000),
        1_766_448_000_123
    );
    let later = DocumentId::new(
        Timestamp::from_millisecond(1_766_448_000_124).unwrap(),
        [0; 10],
    );
    assert!(later > id, "ids sort by time");
    assert_eq!(id.to_string().parse::<DocumentId>().unwrap(), id);
}

#[test]
fn outbox_store_never_mutates() {
    let mut out = MemoryOutbox::new();
    let (a, b) = (doc(1), doc(2));
    for c in [change(a, 1), change(b, 2), change(a, 3)] {
        out.record_change(&space(), &c, at(1)).unwrap();
    }
    out.record_change(&space(), &change(a, 1), at(2)).unwrap(); // same hash again
    let mut relay = MemoryRelay::new();
    let bundle = next_bundle(&out, &space(), &at_most(10), &XorSeal, bid(1))
        .unwrap()
        .unwrap();
    // Connection lost before the receipt: the same changes come again.
    let resent = next_bundle(&out, &space(), &at_most(10), &XorSeal, bid(2))
        .unwrap()
        .unwrap();
    assert_eq!(resent.changes, bundle.changes);
    let receipt = Relay::accept_with(&mut relay, &DeviceId("phone".into()), &resent, at(3), |c| {
        (c.document == b).then_some(RejectReason::Forbidden)
    })
    .unwrap();
    let rejected = acknowledge(&mut out, &receipt).unwrap();
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].document, b);
    assert_eq!(out.pending(&space(), 10).unwrap(), Vec::new());
    assert!(out.is_acknowledged(&space(), &change(b, 2).hash).unwrap());
    out.record_discard(&Discard {
        space: space(),
        document: b,
        hashes: vec![change(b, 2).hash],
        at: at(4),
    })
    .unwrap();
    let pulled = Relay::since(&relay, &space(), out.cursor(&space()).unwrap(), 10).unwrap();
    record_pulled(&mut out, &pulled, at(5)).unwrap();
    assert_eq!(out.cursor(&space()).unwrap(), Cursor(2));
    record_pulled(&mut out, &pulled, at(6)).unwrap(); // replayed pull: no new record
    // The change table still holds every change, unchanged; all writes were appends.
    assert_eq!(out.change_count(), 3);
    assert_eq!(
        out.writes(),
        [
            "record_change",
            "record_change",
            "record_change",
            "record_change",
            "record_receipt",
            "record_discard",
            "record_cursor"
        ]
    );
    assert_eq!(relay.len(&space()), 2, "rejected document not stored");
}

#[test]
fn envelope_types_serde_roundtrip() {
    let d = doc(3);
    let bundle = Bundle {
        id: bid(1),
        space: Space::Teams(Remote::primary("acme.example".parse().unwrap())),
        changes: vec![change(d, 9)],
    };
    let json = serde_json::to_value(&bundle).unwrap();
    assert_eq!(json["space"], "teams:acme.example");
    assert_eq!(json["changes"][0]["document"], d.to_string());
    assert_eq!(
        json["changes"][0]["hash"],
        "0009000000000000000000000000000000000000000000000000000000000000"
    );
    let back: Bundle = serde_json::from_value(json).unwrap();
    assert_eq!(back, bundle);
    let receipt = Receipt {
        bundle: bid(1),
        space: space(),
        at: at(1),
        accepted: vec![change(d, 9).hash],
        rejected: Vec::new(),
        cursor: Cursor(4),
    };
    let text = serde_json::to_string(&receipt).unwrap();
    assert_eq!(serde_json::from_str::<Receipt>(&text).unwrap(), receipt);
    let pulled = Pulled {
        space: Space::Local,
        changes: Vec::new(),
        purged: Vec::new(),
        next: Cursor(4),
        more: false,
    };
    let text = serde_json::to_string(&pulled).unwrap();
    assert_eq!(serde_json::from_str::<Pulled>(&text).unwrap(), pulled);
    assert!(serde_json::from_str::<Space>("\"work:x\"").is_err());
}

fn push(out: &mut MemoryOutbox, relay: &mut MemoryRelay, device: &str, n: u8) {
    while let Some(bundle) = next_bundle(out, &space(), &at_most(2), &XorSeal, bid(n)).unwrap() {
        assert!(
            bundle
                .changes
                .iter()
                .all(|c| !c.bytes.starts_with(b"payload")),
            "relay only sees sealed bytes"
        );
        let receipt = Relay::accept(relay, &DeviceId(device.into()), &bundle, at(10)).unwrap();
        acknowledge(out, &receipt).unwrap();
    }
}

fn pull(out: &mut MemoryOutbox, relay: &MemoryRelay) -> Vec<SealedChange> {
    let mut seen = Vec::new();
    loop {
        let pulled = Relay::since(relay, &space(), out.cursor(&space()).unwrap(), 2).unwrap();
        seen.extend(open_pulled(&pulled, &XorSeal).unwrap());
        record_pulled(out, &pulled, at(11)).unwrap();
        if !pulled.more {
            return seen;
        }
    }
}

#[test]
fn envelope_client_flow_without_doc() {
    let mut relay = MemoryRelay::new();
    let (mut a, mut b) = (MemoryOutbox::new(), MemoryOutbox::new());
    a.record_change(&space(), &change(doc(1), 1), at(1))
        .unwrap();
    a.record_change(&space(), &change(doc(1), 2), at(1))
        .unwrap();
    b.record_change(&space(), &change(doc(2), 3), at(1))
        .unwrap();
    push(&mut a, &mut relay, "a", 1);
    push(&mut b, &mut relay, "b", 2);
    let seen_a = pull(&mut a, &relay);
    let seen_b = pull(&mut b, &relay);
    assert_eq!(seen_a, seen_b);
    let payloads: Vec<&[u8]> = seen_a.iter().map(|c| c.bytes.as_slice()).collect();
    assert_eq!(payloads, [&b"payload 1"[..], b"payload 2", b"payload 3"]);
    assert_eq!(a.cursor(&space()).unwrap(), Cursor(3));
    assert_eq!(
        pull(&mut a, &relay),
        Vec::new(),
        "nothing new after the cursor"
    );
    assert_eq!(
        relay.devices(&space()),
        [
            DeviceId("a".into()),
            DeviceId("a".into()),
            DeviceId("b".into())
        ]
    );
}

fn sized(document: DocumentId, n: u16, bytes: usize) -> SealedChange {
    SealedChange {
        bytes: vec![7; bytes],
        ..change(document, n)
    }
}

/// What a server measures: the JSON of the bundle.
fn body(bundle: &Bundle) -> usize {
    serde_json::to_vec(bundle).unwrap().len()
}

#[test]
fn bundles_stay_below_the_body_limit_and_carry_everything() {
    let mut out = MemoryOutbox::new();
    // 40 changes of 1 MiB: base64 makes 53 MiB of them.
    for n in 0..40 {
        out.record_change(&space(), &sized(doc(1), n, SealedChange::MAX_BYTES), at(1))
            .unwrap();
    }
    let mut relay = MemoryRelay::new();
    let mut sizes = Vec::new();
    while let Some(b) =
        next_bundle(&out, &space(), &BundleLimits::default(), &XorSeal, bid(1)).unwrap()
    {
        assert!(body(&b) <= Bundle::MAX_BYTES, "{} bytes", body(&b));
        sizes.push(b.changes.len());
        let receipt = Relay::accept(&mut relay, &DeviceId("desk".into()), &b, at(2)).unwrap();
        acknowledge(&mut out, &receipt).unwrap();
    }
    assert_eq!(sizes, [11, 11, 11, 7]);
    assert_eq!(relay.len(&space()), 40);
}

#[test]
fn wire_len_is_never_less_than_the_json() {
    for bytes in (0..8).chain([3000, 3001]) {
        let c = sized(doc(1), 1, bytes);
        let json = serde_json::to_vec(&c).unwrap().len() + 1; // and a comma
        assert!((json..json + 16).contains(&c.wire_len()), "{bytes}");
    }
}

#[test]
fn a_change_too_large_is_an_error_after_the_rest_went_out() {
    let mut out = MemoryOutbox::new();
    let (a, b) = (doc(1), doc(2));
    out.record_change(&space(), &sized(a, 0, SealedChange::MAX_BYTES + 1), at(1))
        .unwrap();
    for n in 1..100 {
        out.record_change(&space(), &change(a, n), at(1)).unwrap(); // builds on the large one
    }
    out.record_change(&space(), &sized(b, 200, SealedChange::MAX_BYTES), at(1))
        .unwrap();
    let limits = BundleLimits::default();
    let bundle = next_bundle(&out, &space(), &limits, &XorSeal, bid(1))
        .unwrap()
        .unwrap();
    assert_eq!(bundle.hashes(), [change(b, 200).hash], "the other document");
    let mut relay = MemoryRelay::new();
    let receipt = Relay::accept(&mut relay, &DeviceId("desk".into()), &bundle, at(2)).unwrap();
    acknowledge(&mut out, &receipt).unwrap();
    for _ in 0..2 {
        let stuck = match next_bundle(&out, &space(), &limits, &XorSeal, bid(2)) {
            Err(BundleError::TooLarge(stuck)) => stuck,
            other => panic!("{other:?}"),
        };
        assert_eq!(stuck.len(), 1);
        assert_eq!((stuck[0].document, stuck[0].hash), (a, change(a, 0).hash));
        assert_eq!(stuck[0].bytes, SealedChange::MAX_BYTES + 1);
    }
}

#[test]
fn a_change_counts_within_its_space_only() {
    let mut out = MemoryOutbox::new();
    let c = change(doc(1), 1);
    out.record_change(&Space::Local, &c, at(1)).unwrap();
    out.record_discard(&Discard {
        space: Space::Local,
        document: c.document,
        hashes: vec![c.hash],
        at: at(2),
    })
    .unwrap();
    out.record_change(&space(), &c, at(3)).unwrap();
    assert_eq!(out.pending(&Space::Local, 9).unwrap(), Vec::new());
    assert_eq!(out.pending(&space(), 9).unwrap(), [c]);
}

#[test]
fn local_changes_never_make_a_bundle() {
    let mut out = MemoryOutbox::new();
    out.record_change(&Space::Local, &change(doc(1), 1), at(1))
        .unwrap();
    let limits = BundleLimits::default();
    assert!(
        next_bundle(&out, &Space::Local, &limits, &XorSeal, bid(1))
            .unwrap()
            .is_none()
    );
}
