//! Document tests (feature `doc`): two devices "desk" and "phone" over a blind relay.

#![cfg(feature = "doc")]
#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

use std::path::PathBuf;

use hive_sync::doc::{Actor, Edit, FORMAT, MemoryStore, Replica, Value};
use hive_sync::envelope::{
    BundleId, BundleLimits, ChangeHash, Cursor, DeviceId, DocumentId, MemoryRelay, NoSeal,
    OutboxStore, Pulled, PulledChange, RejectReason, Relay, RelayStore, Remote, Seal, SealError,
    Snapshot, Space,
};
use jiff::Timestamp;

type Device<L> = Replica<MemoryStore, L>;

fn at(s: i64) -> Timestamp {
    Timestamp::from_second(1_766_000_000 + s).unwrap()
}

fn space() -> Space {
    Space::Personal(Remote::primary("hive.example".parse().unwrap()))
}

fn teams() -> Space {
    Space::Teams(Remote::primary("acme.example".parse().unwrap()))
}

fn id(n: u8) -> DocumentId {
    DocumentId::new(at(i64::from(n)), [n; 10])
}

fn device<L: Seal>(actor: u8, seal: L) -> Device<L> {
    Replica::new(MemoryStore::new(), seal)
        .with_actor(space(), Actor([actor; 16]))
        .with_actor(teams(), Actor([actor ^ 0x80; 16]))
}

fn s(v: &str) -> Value {
    Value::Str(v.to_owned())
}

#[derive(Clone, Copy)]
struct XorSeal;

impl Seal for XorSeal {
    fn seal(&self, _space: &Space, plain: &[u8]) -> Vec<u8> {
        plain.iter().map(|b| b ^ 0x5a).collect()
    }
    fn open(&self, _space: &Space, sealed: &[u8]) -> Result<Vec<u8>, SealError> {
        Ok(sealed.iter().map(|b| b ^ 0x5a).collect())
    }
}

fn push<L: Seal>(d: &mut Device<L>, relay: &mut MemoryRelay, name: &str, sp: &Space) {
    let mut n = 0u8;
    while let Some(bundle) = d
        .next_bundle(
            sp,
            &BundleLimits::default(),
            BundleId::new(at(500), [n; 10]),
        )
        .unwrap()
    {
        let receipt = Relay::accept(relay, &DeviceId(name.into()), &bundle, at(501)).unwrap();
        d.acknowledge(&receipt).unwrap();
        n += 1;
    }
}

fn pull<L: Seal>(
    d: &mut Device<L>,
    relay: &MemoryRelay,
    sp: &Space,
) -> Vec<hive_sync::doc::DocChange> {
    let mut out = Vec::new();
    loop {
        let pulled = Relay::since(relay, sp, d.cursor(sp).unwrap(), 100).unwrap();
        out.extend(d.apply(&pulled, at(502)).unwrap().documents);
        if !pulled.more {
            return out;
        }
    }
}

/// desk creates a document with title, done and notes; both devices have it afterwards.
fn shared(
    seal_desk: impl Seal,
    seal_phone: impl Seal,
) -> (Device<impl Seal>, Device<impl Seal>, MemoryRelay) {
    let mut desk = device(0xaa, seal_desk);
    let mut phone = device(0xbb, seal_phone);
    let mut relay = MemoryRelay::new();
    desk.create(
        &space(),
        "note",
        1,
        id(1),
        &[
            Edit::set("title", s("Steuer")),
            Edit::set("done", Value::Bool(false)),
            Edit::text("notes", "Belege sammeln."),
        ],
        at(1),
    )
    .unwrap();
    push(&mut desk, &mut relay, "desk", &space());
    pull(&mut phone, &relay, &space());
    pull(&mut desk, &relay, &space());
    (desk, phone, relay)
}

#[test]
fn local_edit_enters_outbox() {
    let mut desk = device(1, NoSeal);
    let h1 = desk
        .create(
            &space(),
            "note",
            1,
            id(1),
            &[Edit::set("title", s("a"))],
            at(1),
        )
        .unwrap();
    let h2 = desk
        .edit(id(1), &[Edit::set("title", s("b"))], at(2))
        .unwrap()
        .unwrap();
    let pending = desk.store().pending(&space(), 10).unwrap();
    assert_eq!(
        pending.iter().map(|c| c.hash).collect::<Vec<_>>(),
        vec![h1, h2]
    );
    assert!(
        pending
            .iter()
            .all(|c| c.format == FORMAT && c.document == id(1))
    );
    assert_eq!(desk.view(id(1)).unwrap().value("title"), Some(s("b")));
}

/// Two equal records made in the same second (an import) are two documents on every device.
#[test]
fn equal_documents_of_one_second_both_arrive() {
    let mut desk = device(1, NoSeal);
    let mut relay = MemoryRelay::new();
    for n in [1, 2] {
        desk.create(
            &space(),
            "note",
            1,
            id(n),
            &[Edit::set("title", s("Milch"))],
            at(1),
        )
        .unwrap();
    }
    push(&mut desk, &mut relay, "desk", &space());
    let mut phone = device(2, NoSeal);
    pull(&mut phone, &relay, &space());
    for n in [1, 2] {
        assert_eq!(phone.view(id(n)).unwrap().value("title"), Some(s("Milch")));
    }
}

#[test]
fn unacknowledged_bundle_is_resent_identically() {
    let mut desk = device(1, XorSeal);
    let mut relay = MemoryRelay::new();
    desk.create(
        &space(),
        "note",
        1,
        id(1),
        &[Edit::set("title", s("a"))],
        at(1),
    )
    .unwrap();
    desk.edit(id(1), &[Edit::text("notes", "x")], at(2))
        .unwrap();
    let first = desk
        .next_bundle(
            &space(),
            &BundleLimits::default(),
            BundleId::new(at(3), [1; 10]),
        )
        .unwrap()
        .unwrap();
    let lost = Relay::accept(&mut relay, &DeviceId("desk".into()), &first, at(4)).unwrap();
    drop(lost); // receipt never arrives
    let again = desk
        .next_bundle(
            &space(),
            &BundleLimits::default(),
            BundleId::new(at(5), [2; 10]),
        )
        .unwrap()
        .unwrap();
    assert_eq!(again.changes, first.changes);
    let receipt = Relay::accept(&mut relay, &DeviceId("desk".into()), &again, at(6)).unwrap();
    assert_eq!(relay.len(&space()), 2);
    assert_eq!(receipt.accepted, first.hashes());
    desk.acknowledge(&receipt).unwrap();
    assert!(
        desk.next_bundle(
            &space(),
            &BundleLimits::default(),
            BundleId::new(at(7), [3; 10])
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn apply_reports_changed_and_conflicted_fields() {
    let (mut desk, mut phone, mut relay) = shared(NoSeal, NoSeal);
    desk.edit(
        id(1),
        &[Edit::set("title", s("Steuer 2026 (Desktop)"))],
        at(10),
    )
    .unwrap();
    phone
        .edit(
            id(1),
            &[
                Edit::set("title", s("Steuererklärung (Handy)")),
                Edit::set("done", Value::Bool(true)),
            ],
            at(11),
        )
        .unwrap();
    push(&mut desk, &mut relay, "desk", &space());
    push(&mut phone, &mut relay, "phone", &space());
    let on_desk = pull(&mut desk, &relay, &space());
    let on_phone = pull(&mut phone, &relay, &space());
    assert_eq!(on_desk.len(), 1);
    assert_eq!(on_desk[0].conflicted, vec!["title".to_owned()]);
    assert!(on_desk[0].changed.contains(&"done".to_owned()));
    assert_eq!(
        on_phone[0].conflicted,
        vec!["title".to_owned()],
        "also where the own value won"
    );
    let (vd, vp) = (desk.view(id(1)).unwrap(), phone.view(id(1)).unwrap());
    assert_eq!(vd.heads(), vp.heads());
    assert_eq!(vd.value("title"), vp.value("title"));
    let mut all = vec![vd.value("title").unwrap()];
    all.extend(vd.conflicts("title"));
    all.sort_by_key(|v| format!("{v:?}"));
    assert_eq!(
        all,
        vec![s("Steuer 2026 (Desktop)"), s("Steuererklärung (Handy)")]
    );
    assert_eq!(vd.conflicts("done"), Vec::new());
}

#[test]
fn own_echo_reports_nothing() {
    let mut desk = device(1, NoSeal);
    let mut relay = MemoryRelay::new();
    desk.create(
        &space(),
        "note",
        1,
        id(1),
        &[Edit::set("title", s("a"))],
        at(1),
    )
    .unwrap();
    push(&mut desk, &mut relay, "desk", &space());
    let applied = pull(&mut desk, &relay, &space());
    assert_eq!(applied, Vec::new());
    assert_eq!(desk.cursor(&space()).unwrap(), Cursor(1));
}

#[test]
fn blind_relay_sealed_reverse_and_duplicate_converge() {
    let mut desk = device(1, XorSeal);
    let mut phone = device(2, XorSeal);
    let mut relay = MemoryRelay::new();
    desk.create(
        &space(),
        "note",
        1,
        id(1),
        &[Edit::text("notes", "")],
        at(1),
    )
    .unwrap();
    for i in 0..20 {
        let text = format!("{}{i} ", desk.view(id(1)).unwrap().text("notes").unwrap());
        desk.edit(
            id(1),
            &[
                Edit::set("title", s(&format!("t{i}"))),
                Edit::text("notes", text),
            ],
            at(2 + i),
        )
        .unwrap();
    }
    let plain = desk.store().pending(&space(), 500).unwrap();
    push(&mut desk, &mut relay, "desk", &space());
    let stored = Relay::since(&relay, &space(), Cursor::START, 500).unwrap();
    assert_eq!(stored.changes.len(), 21);
    for (p, s) in plain.iter().zip(&stored.changes) {
        assert_ne!(p.bytes, s.change.bytes, "relay holds sealed bytes only");
    }
    // Reverse order, then everything again.
    let mut changes: Vec<PulledChange> = stored.changes.iter().rev().cloned().collect();
    changes.extend(stored.changes.iter().cloned());
    let scrambled = Pulled {
        space: space(),
        changes,
        purged: Vec::new(),
        next: stored.next,
        more: false,
    };
    phone.apply(&scrambled, at(100)).unwrap();
    phone.apply(&scrambled, at(101)).unwrap();
    let (vd, vp) = (desk.view(id(1)).unwrap(), phone.view(id(1)).unwrap());
    assert_eq!(vd.heads(), vp.heads());
    assert_eq!(vp.value("title"), Some(s("t19")));
    assert_eq!(vp.text("notes"), vd.text("notes"));
}

#[test]
fn missing_predecessors_are_held_then_applied() {
    let mut desk = device(1, NoSeal);
    let mut phone = device(2, NoSeal);
    let mut relay = MemoryRelay::new();
    desk.create(
        &space(),
        "note",
        1,
        id(1),
        &[Edit::set("title", s("t0"))],
        at(1),
    )
    .unwrap();
    for i in 1..6 {
        desk.edit(id(1), &[Edit::set("title", s(&format!("t{i}")))], at(1 + i))
            .unwrap();
    }
    push(&mut desk, &mut relay, "desk", &space());
    let all = Relay::since(&relay, &space(), Cursor::START, 100).unwrap();
    let tail = Pulled {
        space: space(),
        changes: all.changes[3..].to_vec(),
        purged: Vec::new(),
        next: Cursor::START,
        more: false,
    };
    let applied = phone.apply(&tail, at(50)).unwrap();
    assert_eq!(applied.documents, Vec::new());
    assert!(!phone.exists(id(1)).unwrap(), "nothing applicable yet");
    let head = Pulled {
        space: space(),
        changes: all.changes[..3].to_vec(),
        purged: Vec::new(),
        next: all.next,
        more: false,
    };
    let applied = phone.apply(&head, at(51)).unwrap();
    assert_eq!(applied.documents.len(), 1);
    assert!(applied.documents[0].created);
    let vp = phone.view(id(1)).unwrap();
    assert_eq!(vp.value("title"), Some(s("t5")), "held changes applied too");
    assert_eq!(vp.heads(), desk.view(id(1)).unwrap().heads());
}

#[test]
fn teams_rejection_discards_local_version() {
    let mut server = device(1, NoSeal);
    let mut phone = device(2, NoSeal);
    let mut relay = MemoryRelay::new();
    server
        .create(
            &teams(),
            "task",
            1,
            id(1),
            &[Edit::set("title", s("Angebot"))],
            at(1),
        )
        .unwrap();
    push(&mut server, &mut relay, "server", &teams());
    pull(&mut phone, &relay, &teams());
    phone
        .edit(id(1), &[Edit::set("title", s("Angebot privat"))], at(2))
        .unwrap();
    let bundle = phone
        .next_bundle(
            &teams(),
            &BundleLimits::default(),
            BundleId::new(at(3), [1; 10]),
        )
        .unwrap()
        .unwrap();
    let receipt = Relay::accept_with(
        &mut relay,
        &DeviceId("phone".into()),
        &bundle,
        at(4),
        |_| Some(RejectReason::Forbidden),
    )
    .unwrap();
    let rejected = phone.acknowledge(&receipt).unwrap();
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].reason, RejectReason::Forbidden);
    let snapshot = server.snapshot(id(1)).unwrap();
    let differing = phone
        .discard_local(id(1), &snapshot, Actor([0x22; 16]), at(5))
        .unwrap();
    assert_eq!(differing, vec!["title".to_owned()]);
    assert_eq!(
        phone.view(id(1)).unwrap().value("title"),
        Some(s("Angebot"))
    );
    assert_eq!(phone.store().pending(&teams(), 10).unwrap(), Vec::new());
    // Writing goes on with the fresh actor and reaches the server.
    phone
        .edit(id(1), &[Edit::set("title", s("Angebot v2"))], at(6))
        .unwrap();
    push(&mut phone, &mut relay, "phone", &teams());
    pull(&mut server, &relay, &teams());
    assert_eq!(
        server.view(id(1)).unwrap().value("title"),
        Some(s("Angebot v2"))
    );
    assert_eq!(
        server.view(id(1)).unwrap().heads(),
        phone.view(id(1)).unwrap().heads()
    );
}

#[test]
fn snapshot_roundtrip_same_state() {
    let (mut desk, mut phone, mut relay) = shared(XorSeal, XorSeal);
    desk.edit(id(1), &[Edit::set("title", s("A"))], at(10))
        .unwrap();
    phone
        .edit(id(1), &[Edit::set("title", s("B"))], at(10))
        .unwrap();
    push(&mut phone, &mut relay, "phone", &space());
    pull(&mut desk, &relay, &space());
    let sealed = desk.snapshot(id(1)).unwrap();
    relay
        .append_snapshot(
            &space(),
            &Snapshot {
                document: id(1),
                up_to: relay.head(&space()).unwrap(),
                format: FORMAT.into(),
                bytes: sealed.clone(),
            },
        )
        .unwrap();
    let mut fresh = device(3, XorSeal);
    let bytes = relay
        .latest_snapshot(&space(), id(1))
        .unwrap()
        .unwrap()
        .bytes;
    let change = fresh
        .apply_snapshot(&space(), id(1), &bytes)
        .unwrap()
        .unwrap();
    assert!(change.created);
    assert_eq!(change.conflicted, vec!["title".to_owned()]);
    let (vd, vf) = (desk.view(id(1)).unwrap(), fresh.view(id(1)).unwrap());
    assert_eq!(vf.heads(), vd.heads());
    assert_eq!(vf.value("title"), vd.value("title"));
    assert_eq!(vf.conflicts("title"), vd.conflicts("title"));
    assert_eq!(vf.text("notes"), Some("Belege sammeln.".to_owned()));
    assert!(XorSeal.open(&space(), &sealed).is_ok_and(|p| p != sealed));
}

#[test]
fn conflict_disappears_after_new_set() {
    let (mut desk, mut phone, mut relay) = shared(NoSeal, NoSeal);
    desk.edit(id(1), &[Edit::set("title", s("A"))], at(10))
        .unwrap();
    phone
        .edit(id(1), &[Edit::set("title", s("B"))], at(10))
        .unwrap();
    push(&mut desk, &mut relay, "desk", &space());
    push(&mut phone, &mut relay, "phone", &space());
    pull(&mut desk, &relay, &space());
    pull(&mut phone, &relay, &space());
    assert_eq!(desk.view(id(1)).unwrap().conflicts("title").len(), 1);
    let current = desk.view(id(1)).unwrap().value("title").unwrap();
    // Setting the same winning value again resolves the conflict, too.
    assert!(
        desk.edit(id(1), &[Edit::Set("title".into(), current)], at(11))
            .unwrap()
            .is_some()
    );
    assert_eq!(desk.view(id(1)).unwrap().conflicts("title"), Vec::new());
    push(&mut desk, &mut relay, "desk", &space());
    pull(&mut phone, &relay, &space());
    assert_eq!(phone.view(id(1)).unwrap().conflicts("title"), Vec::new());
}

#[test]
fn edit_without_change_is_none() {
    let mut desk = device(1, NoSeal);
    desk.create(
        &space(),
        "note",
        1,
        id(1),
        &[Edit::set("title", s("a")), Edit::text("notes", "n")],
        at(1),
    )
    .unwrap();
    let none = desk
        .edit(
            id(1),
            &[Edit::set("title", s("a")), Edit::text("notes", "n")],
            at(2),
        )
        .unwrap();
    assert_eq!(none, None);
    assert_eq!(desk.store().pending(&space(), 10).unwrap().len(), 1);
}

// ---- long texts --------------------------------------------------------------------------

/// Desk and phone share `old` as notes, then set them to `desk` and `phone` at the same time.
/// Returns the notes both have afterwards.
fn merged(old: &str, desk_text: &str, phone_text: &str) -> String {
    let (mut desk, mut phone, mut relay) = shared(NoSeal, NoSeal);
    desk.edit(id(1), &[Edit::text("notes", old)], at(2))
        .unwrap();
    push(&mut desk, &mut relay, "desk", &space());
    pull(&mut phone, &relay, &space());
    desk.edit(id(1), &[Edit::text("notes", desk_text)], at(3))
        .unwrap();
    phone
        .edit(id(1), &[Edit::text("notes", phone_text)], at(4))
        .unwrap();
    push(&mut desk, &mut relay, "desk", &space());
    push(&mut phone, &mut relay, "phone", &space());
    pull(&mut desk, &relay, &space());
    pull(&mut phone, &relay, &space());
    let (a, b) = (desk.view(id(1)).unwrap(), phone.view(id(1)).unwrap());
    assert_eq!(a.heads(), b.heads());
    assert_eq!(a.text("notes"), b.text("notes"));
    a.text("notes").unwrap()
}

fn long_notes() -> String {
    (0..300)
        .map(|i| format!("Line {i} of the notes, with some words.\n"))
        .collect::<Vec<_>>()
        .concat()
}

#[test]
fn edits_at_different_places_of_a_long_text_both_stay() {
    let old = long_notes();
    let desk = old
        .replace("Line 10 of", "Line ten of")
        .replace("Line 270 of the notes", "Line 270 of my notes");
    let phone = format!("Start\n{old}End\n").replace("Line 150 of the notes, with", "Without");
    let expected = desk.replace("Line 150 of the notes, with", "Without");
    assert_eq!(
        merged(&old, &desk, &phone),
        format!("Start\n{expected}End\n")
    );
}

#[test]
fn a_replaced_text_and_a_changed_word_converge() {
    let old = long_notes();
    let new = "Etwas ganz anderes 🐝 ".repeat(500);
    let phone = old.replace("Line 150 of", "Line fivehundred of");
    // The whole new text is there; of the old one only what the phone wrote.
    let both = merged(&old, &new, &phone);
    assert_eq!(both.replacen("fivehundred", "", 1), new);
}

#[test]
fn an_emoji_is_never_torn_apart() {
    // Woman, woman, girl -> woman, woman, boy; both devices change the same one.
    let family = |child: &str| format!("Wir: 👩\u{200d}👩\u{200d}{child}!");
    let both = merged(&family("👧"), &family("👦"), &family("👶"));
    let (a, b) = ("👩\u{200d}👩\u{200d}👦", "👩\u{200d}👩\u{200d}👶");
    assert!(
        [format!("Wir: {a}{b}!"), format!("Wir: {b}{a}!")].contains(&both),
        "{both}"
    );
}

// ---- format guard ------------------------------------------------------------------------

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/doc-automerge-0.13.0")
}

/// The frozen sample: a document with every value kind, a text and a title conflict.
/// Returns the desk device and the relay with all changes.
fn sample() -> (Device<NoSeal>, MemoryRelay) {
    let mut desk = device(0xaa, NoSeal);
    let mut phone = device(0xbb, NoSeal);
    let mut relay = MemoryRelay::new();
    desk.create(
        &space(),
        "sample",
        1,
        id(9),
        &[
            Edit::set("title", s("Steuer")),
            Edit::set("done", Value::Bool(true)),
            Edit::set("count", Value::Int(-42)),
            Edit::set("nothing", Value::Null),
            Edit::text("notes", "Belege sammeln.\nÄ ö ü ß 🐝"),
        ],
        at(1),
    )
    .unwrap();
    push(&mut desk, &mut relay, "desk", &space());
    pull(&mut phone, &relay, &space());
    desk.edit(
        id(9),
        &[Edit::set("title", s("Steuer 2026 (Desktop)"))],
        at(2),
    )
    .unwrap();
    phone
        .edit(
            id(9),
            &[Edit::set("title", s("Steuererklärung (Handy)"))],
            at(3),
        )
        .unwrap();
    push(&mut desk, &mut relay, "desk", &space());
    push(&mut phone, &mut relay, "phone", &space());
    pull(&mut desk, &relay, &space());
    (desk, relay)
}

/// Writes the fixtures. Run once on purpose:
/// `cargo test -p hive-sync --test doc -- --ignored write_fixtures`.
#[test]
#[ignore = "writes the frozen fixtures; run only when adding a new sample"]
fn write_fixtures() {
    let (desk, relay) = sample();
    let dir = fixture_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("snapshot.bin"), desk.snapshot(id(9)).unwrap()).unwrap();
    let all = Relay::since(&relay, &space(), Cursor::START, 100).unwrap();
    for (i, c) in all.changes.iter().enumerate() {
        std::fs::write(dir.join(format!("change-{i:02}.bin")), &c.change.bytes).unwrap();
        std::fs::write(
            dir.join(format!("change-{i:02}.hash")),
            c.change.hash.to_string(),
        )
        .unwrap();
    }
    let heads: Vec<String> = desk
        .view(id(9))
        .unwrap()
        .heads()
        .iter()
        .map(ToString::to_string)
        .collect();
    std::fs::write(dir.join("heads.txt"), heads.join("\n")).unwrap();
    std::fs::write(dir.join("id.txt"), id(9).to_string()).unwrap();
}

fn check_sample(v: &hive_sync::doc::DocView, expected: &[ChangeHash]) {
    assert_eq!(v.heads(), expected);
    assert_eq!(v.value("kind"), Some(s("sample")));
    assert_eq!(v.value("schema"), Some(Value::Int(1)));
    assert_eq!(v.value("done"), Some(Value::Bool(true)));
    assert_eq!(v.value("count"), Some(Value::Int(-42)));
    assert_eq!(v.value("nothing"), Some(Value::Null));
    assert_eq!(
        v.text("notes"),
        Some("Belege sammeln.\nÄ ö ü ß 🐝".to_owned())
    );
    let mut titles = vec![v.value("title").unwrap()];
    titles.extend(v.conflicts("title"));
    titles.sort_by_key(|t| format!("{t:?}"));
    assert_eq!(
        titles,
        vec![s("Steuer 2026 (Desktop)"), s("Steuererklärung (Handy)")]
    );
}

#[test]
fn format_guard_fixture_loads() {
    let dir = fixture_dir();
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    let doc_id: DocumentId = read("id.txt").trim().parse().unwrap();
    let expected: Vec<ChangeHash> = read("heads.txt")
        .lines()
        .map(|l| l.parse().unwrap())
        .collect();

    // 1. The saved document.
    let snapshot = std::fs::read(dir.join("snapshot.bin")).unwrap();
    let mut from_snapshot = device(0xcc, NoSeal);
    let loaded = from_snapshot
        .apply_snapshot(&space(), doc_id, &snapshot)
        .unwrap()
        .unwrap();
    assert_eq!(loaded.kind, "sample");
    check_sample(&from_snapshot.view(doc_id).unwrap(), &expected);

    // 2. The single changes, as the relay stores them.
    let mut changes = Vec::new();
    for i in 0.. {
        let Ok(bytes) = std::fs::read(dir.join(format!("change-{i:02}.bin"))) else {
            break;
        };
        let hash: ChangeHash = read(&format!("change-{i:02}.hash")).trim().parse().unwrap();
        changes.push(PulledChange {
            cursor: Cursor(i + 1),
            change: hive_sync::envelope::SealedChange {
                document: doc_id,
                hash,
                format: FORMAT.into(),
                bytes,
            },
        });
    }
    assert_eq!(changes.len(), 3);
    let mut from_changes = device(0xdd, NoSeal);
    let next = Cursor(changes.len() as u64);
    from_changes
        .apply(
            &Pulled {
                space: space(),
                changes,
                purged: Vec::new(),
                next,
                more: false,
            },
            at(9),
        )
        .unwrap();
    check_sample(&from_changes.view(doc_id).unwrap(), &expected);

    // 3. A reader can keep writing on top of the frozen document.
    assert!(
        from_snapshot
            .edit(doc_id, &[Edit::set("title", s("weiter"))], at(9))
            .unwrap()
            .is_some()
    );
}

/// D1: the relay deletes a document for good; a device removes it and drops its unsent changes.
#[test]
fn purged_document_is_forgotten_on_the_device() {
    let (mut desk, mut phone, mut relay) = shared(XorSeal, XorSeal);
    phone
        .edit(id(1), &[Edit::set("title", s("offline"))], at(20))
        .unwrap();
    Relay::purge(&mut relay, &space(), &[id(1)], at(21)).unwrap();
    let pulled = Relay::since(&relay, &space(), phone.cursor(&space()).unwrap(), 100).unwrap();
    let applied = phone.apply(&pulled, at(22)).unwrap();
    assert_eq!(applied.purged, vec![id(1)]);
    assert!(!phone.exists(id(1)).unwrap());
    assert!(
        phone
            .next_bundle(
                &space(),
                &BundleLimits::default(),
                BundleId::new(at(23), [1; 10])
            )
            .unwrap()
            .is_none(),
        "the unsent change of the purged document is discarded"
    );
    pull(&mut desk, &relay, &space());
    assert!(!desk.exists(id(1)).unwrap());
}

/// D2: a new device starts from snapshots and the resume cursor, and ends where the others are.
#[test]
fn bootstrap_from_snapshots_converges() {
    let (mut desk, mut phone, mut relay) = shared(XorSeal, XorSeal);
    desk.create(
        &space(),
        "note",
        1,
        id(2),
        &[Edit::set("title", s("Zwei"))],
        at(30),
    )
    .unwrap();
    push(&mut desk, &mut relay, "desk", &space());
    let up_to = relay.head(&space()).unwrap();
    Relay::put_snapshot(
        &mut relay,
        &space(),
        &Snapshot {
            document: id(1),
            up_to,
            format: FORMAT.into(),
            bytes: desk.snapshot(id(1)).unwrap(),
        },
    )
    .unwrap();
    phone
        .edit(id(1), &[Edit::set("done", Value::Bool(true))], at(31))
        .unwrap();
    push(&mut phone, &mut relay, "phone", &space());

    let mut fresh = device(3, XorSeal);
    let boot = Relay::bootstrap(&relay, &space()).unwrap();
    assert!(
        boot.resume < up_to,
        "id(2) has no snapshot, so its change is pulled"
    );
    for snap in &boot.snapshots {
        fresh
            .apply_snapshot(&space(), snap.document, &snap.bytes)
            .unwrap();
    }
    let rest = Relay::since(&relay, &space(), boot.resume, 100).unwrap();
    fresh.apply(&rest, at(32)).unwrap();
    pull(&mut desk, &relay, &space());
    for n in [1, 2] {
        let (f, d) = (fresh.view(id(n)).unwrap(), desk.view(id(n)).unwrap());
        assert_eq!(f.heads(), d.heads(), "document {n}");
    }
    assert_eq!(
        fresh.view(id(1)).unwrap().value("done"),
        Some(Value::Bool(true))
    );
}
