//! Format guard: frozen documents written by this version must stay readable.

#![expect(clippy::unwrap_used, reason = "tests")]

mod common;

use std::path::PathBuf;

use common::{
    Device, Pair, XorSeal, account, addr, at, day, device, directory, id, key, mail, never, space,
    tag,
};
use hive_contacts::{
    CardPatch, Direction, Link, Manual, PhonebookEntry, address_id, load_contact, merge, set_note,
    sync_phonebook, trash, update_contact,
};
use hive_sync::doc::{Edit, Value};
use hive_sync::envelope::Seal;

const PERSON: u8 = 51;

/// One observation as compared: account, device, sent, received, last, name.
type Seen = (
    String,
    String,
    i64,
    i64,
    Option<jiff::Timestamp>,
    Option<String>,
);

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/schema-1")
}

fn anna() -> hive_sync::envelope::DocumentId {
    address_id(&key(), &addr("anna@example.org"), 0)
}

/// Writes the frozen address entry and person. Run once on purpose:
/// `cargo test -p hive-contacts --test fixtures -- --ignored write_fixtures`.
#[test]
#[ignore = "writes the frozen fixtures; run only when adding a new sample"]
fn write_fixtures() {
    let mut p = Pair::new();
    mail(
        &mut p.desk,
        "Anna@Example.org",
        Some("Anna"),
        Direction::Received,
        "ich@example.net",
        "desk",
        day(1),
    );
    mail(
        &mut p.phone,
        "anna@example.org",
        Some("Anna S."),
        Direction::Sent,
        "ich@example.net",
        "phone",
        day(2),
    );
    mail(
        &mut p.phone,
        "anna@example.org",
        None,
        Direction::Received,
        "privat@example.com",
        "phone",
        day(3),
    );
    let entry = PhonebookEntry {
        key: "k1".into(),
        name: Some("Anna Schmidt".into()),
        org: Some("Uni Bonn".into()),
        emails: vec!["anna@example.org".into()],
        ..PhonebookEntry::default()
    };
    let mut new_id = || id(PERSON);
    let dir_now0 = directory(&p.phone);
    sync_phonebook(
        &mut p.phone,
        &dir_now0,
        &space(),
        &key(),
        &tag("phone"),
        &[entry],
        true,
        &mut new_id,
        &never,
        at(10),
    )
    .unwrap();
    p.sync();
    let name = CardPatch {
        name: Some(Manual::Set("Anna (Uni)".into())),
        ..CardPatch::default()
    };
    update_contact(&mut p.desk, anna(), &name, at(11)).unwrap();
    merge(&mut p.desk, anna(), id(PERSON), at(12)).unwrap();
    set_note(
        &mut p.desk,
        id(PERSON),
        "Kennt Bastian\naus Bonn 🐝",
        at(13),
    )
    .unwrap();
    p.desk
        .edit(
            id(PERSON),
            &[Edit::set(
                "vcard_extra",
                Value::Str("TEL;TYPE=cell:+49 170 1\nitem1.X-ABLabel:Büro".into()),
            )],
            at(14),
        )
        .unwrap();
    let dir_now1 = directory(&p.desk);
    trash(&mut p.desk, &dir_now1, anna(), "bastian", at(30)).unwrap();
    p.sync();
    let dir = fixture_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for (file, doc) in [("address.bin", anna()), ("person.bin", id(PERSON))] {
        let bytes = XorSeal
            .open(&space(), &p.desk.snapshot(doc).unwrap())
            .unwrap();
        std::fs::write(dir.join(file), bytes).unwrap();
    }
}

fn load_fixture(name: &str, doc: hive_sync::envelope::DocumentId) -> Device {
    let bytes = std::fs::read(fixture_dir().join(name)).unwrap();
    let mut reader = device(0xcc);
    reader
        .apply_snapshot(&space(), doc, &XorSeal.seal(&space(), &bytes))
        .unwrap()
        .unwrap();
    reader
}

#[test]
fn format_guard_address_fixture() {
    let reader = load_fixture("address.bin", anna());
    let doc = load_contact(&reader, anna()).unwrap();
    assert_eq!(doc.schema, 1);
    assert_eq!(doc.address.as_deref(), Some("anna@example.org"));
    // Both devices created the entry offline; Automerge keeps the value of the larger
    // actor (the phone, 0xbb) for the concurrent `display`.
    assert_eq!(doc.display.as_deref(), Some("anna@example.org"));
    let own = account("ich@example.net");
    let private = account("privat@example.com");
    let mut seen: Vec<Seen> = doc
        .observed
        .iter()
        .map(|o| {
            (
                o.account.clone(),
                o.device.clone(),
                o.sent,
                o.received,
                o.last,
                o.name.clone(),
            )
        })
        .collect();
    seen.sort();
    let mut want = vec![
        (
            own.as_str().to_owned(),
            "desk".to_owned(),
            0,
            1,
            Some(day(1)),
            Some("Anna".to_owned()),
        ),
        (
            own.as_str().to_owned(),
            "phone".to_owned(),
            1,
            0,
            Some(day(2)),
            Some("Anna S.".to_owned()),
        ),
        (
            private.as_str().to_owned(),
            "phone".to_owned(),
            0,
            1,
            Some(day(3)),
            None,
        ),
    ];
    want.sort();
    assert_eq!(seen, want);
    assert_eq!(doc.manual.name.as_deref(), Some("Anna (Uni)"));
    assert_eq!(doc.link_manual, Link::To(id(PERSON)));
    assert_eq!(doc.link_phonebook, Some(id(PERSON)));
    assert_eq!(
        (doc.deleted_at, doc.deleted_by.as_deref()),
        (Some(at(30)), Some("bastian"))
    );
    assert_eq!(doc.created_at, Some(day(1)).max(doc.created_at));
    assert!(doc.extra.is_empty(), "{:?}", doc.extra);
}

#[test]
fn format_guard_person_fixture() {
    let reader = load_fixture("person.bin", id(PERSON));
    let doc = load_contact(&reader, id(PERSON)).unwrap();
    assert_eq!((doc.schema, doc.address.clone()), (1, None));
    assert_eq!(doc.phonebook.len(), 1);
    let pb = &doc.phonebook[0];
    assert_eq!(
        (pb.device.as_str(), pb.reference.as_deref()),
        ("phone", Some("k1"))
    );
    assert_eq!(pb.card.name.as_deref(), Some("Anna Schmidt"));
    assert_eq!(pb.card.org.as_deref(), Some("Uni Bonn"));
    assert_eq!(pb.emails, ["anna@example.org"]);
    assert_eq!(pb.at, Some(at(10)));
    assert_eq!(doc.note, "Kennt Bastian\naus Bonn 🐝");
    assert_eq!(
        doc.vcard_extra,
        ["TEL;TYPE=cell:+49 170 1", "item1.X-ABLabel:Büro"]
    );
    assert_eq!(doc.deleted_at, Some(at(30)));
    assert!(doc.extra.is_empty(), "{:?}", doc.extra);
}
