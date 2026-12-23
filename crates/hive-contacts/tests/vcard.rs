//! vCard 4.0 and 3.0: round trips, import of changed fields only, linking by X-HIVE-ID.

#![expect(clippy::unwrap_used, reason = "tests")]

mod common;

use common::{Device, at, contact_of, device, directory, docs, id, key, mail, never, space};
use hive_contacts::{
    CardPatch, Direction, MAX_VCARD_BYTES, Manual, VCardError, VCardReport, apply_vcard, merge,
    parse_vcard, to_vcard, update_contact,
};
use hive_sync::envelope::DocumentId;

fn import(d: &mut Device, text: &str, next: u8) -> VCardReport {
    let cards = parse_vcard(text).unwrap();
    assert_eq!(cards.len(), 1);
    let mut n = next;
    let mut new_id = move || {
        n += 1;
        id(n)
    };
    let dir_now0 = directory(d);
    apply_vcard(
        d,
        &dir_now0,
        &space(),
        &key(),
        &cards[0],
        &mut new_id,
        &never,
        at(50),
    )
    .unwrap()
}

fn export(d: &Device, contact: DocumentId) -> String {
    let dir_now1 = directory(d);
    to_vcard(&dir_now1, contact).unwrap()
}

const FULL_V4: &str = "BEGIN:VCARD\r\n\
VERSION:4.0\r\n\
FN:Müller\\, Anna\\; \\\\ 🐝\r\n\
N:Müller;Anna;Maria,Luise;Dr.;\r\n\
ORG:Firma\\, GmbH;Abt\\; 1\r\n\
TITLE:Chefin\\, Einkauf\r\n\
item1.EMAIL;TYPE=work:anna@work.example\r\n\
item1.X-ABLabel:Büro\r\n\
EMAIL;TYPE=\"home,pref\":Anna@Home.example\r\n\
TEL;TYPE=cell;VALUE=text:+49 170 1234567\r\n\
ADR;TYPE=home:;;Straße 1;Stadt;;12345;DE\r\n\
NOTE:Zeile 1\\nZeile 2\\, mit \\; und \\\\ 🐝 und einem langen Text\\, der über fünfundsiebzig \r\n Oktette hinausgeht\r\n\
END:VCARD\r\n";

#[test]
fn vcard4_roundtrip_keeps_everything() {
    let mut d = device(0xaa);
    let r = import(&mut d, FULL_V4, 50);
    assert!(r.created);
    let person = r.contact.unwrap();
    let dir_now2 = directory(&d);
    let c = contact_of(&dir_now2, person);
    assert_eq!(c.name.as_ref().unwrap().value, "Müller, Anna; \\ 🐝");
    assert_eq!(c.n.as_ref().unwrap().value, "Müller;Anna;Maria,Luise;Dr.;");
    assert_eq!(c.org.as_ref().unwrap().value, "Firma\\, GmbH;Abt\\; 1");
    assert_eq!(c.title.as_ref().unwrap().value, "Chefin, Einkauf");
    assert_eq!(
        c.note,
        "Zeile 1\nZeile 2, mit ; und \\ 🐝 und einem langen Text, der über fünfundsiebzig Oktette hinausgeht"
    );
    assert_eq!(c.addresses.len(), 2);
    let first = export(&d, person);
    for physical in first.split("\r\n") {
        assert!(physical.len() <= 75, "folded: {physical:?}");
    }
    let unfolded = first.replace("\r\n ", "");
    for kept in [
        "item1.X-ABLabel:Büro",
        "TEL;TYPE=cell;VALUE=text:+49 170 1234567",
        "ADR;TYPE=home:;;Straße 1;Stadt;;12345;DE",
        "item1.EMAIL;TYPE=work;X-HIVE-ID=",
        "EMAIL;TYPE=\"home,pref\";X-HIVE-ID=",
        "N:Müller;Anna;Maria,Luise;Dr.;",
        "UID:urn:uuid:",
        "X-HIVE-HEADS:",
    ] {
        assert!(unfolded.contains(kept), "missing {kept:?} in\n{unfolded}");
    }
    let again = import(&mut d, &first, 70);
    assert_eq!(
        (
            again.created,
            again.changed.len(),
            again.linked,
            again.split
        ),
        (false, 0, 0, 0)
    );
    assert_eq!(
        export(&d, person),
        first,
        "export, import, export gives the same text"
    );
}

const APPLE_V3: &str = "BEGIN:VCARD\r\n\
VERSION:3.0\r\n\
N:Schmidt;Anna;;;\r\n\
FN:Anna Schmidt\r\n\
ORG:Uni Bonn;\r\n\
item1.EMAIL;type=INTERNET;type=pref:anna@uni-bonn.example\r\n\
item1.X-ABLabel:_$!<Other>!$_\r\n\
EMAIL;type=INTERNET;type=HOME:anna@home.example\r\n\
TEL;type=CELL;type=VOICE;type=pref:+49 170 1234567\r\n\
PHOTO;ENCODING=b;TYPE=JPEG:/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgICAgMCAgIDAwMDBAYE\r\n \
 BAQEBAgGBgUGCQgKCgkICQkKDA8MCgsOCwkJDRENDg8QEBEQCgwSExIQEw8QEBD\r\n\
X-ABUID:5AD380FD-B2DE-4261-BA99-DE1D1DB52FBE\\:ABPerson\r\n\
END:VCARD\r\n";

#[test]
fn vcard3_import_export_reimport() {
    let cards = parse_vcard(APPLE_V3).unwrap();
    assert_eq!((cards[0].version, cards[0].dropped_photos), (3, 1));
    assert_eq!(
        cards[0].emails[0].prefix,
        "item1.EMAIL;type=INTERNET;type=pref"
    );
    let mut d = device(0xaa);
    let person = import(&mut d, APPLE_V3, 50).contact.unwrap();
    let dir_now3 = directory(&d);
    let c = contact_of(&dir_now3, person);
    assert_eq!(c.display_name(), "Anna Schmidt");
    assert_eq!(c.n.unwrap().value, "Schmidt;Anna;;;");
    assert_eq!(c.org.unwrap().value, "Uni Bonn;");
    assert_eq!(c.addresses.len(), 2);
    let first = export(&d, person);
    assert!(first.starts_with("BEGIN:VCARD\r\nVERSION:4.0\r\n"));
    assert!(!first.contains("PHOTO"));
    assert!(first.contains("X-ABUID:5AD380FD-B2DE-4261-BA99-DE1D1DB52FBE\\:ABPerson"));
    let again = import(&mut d, &first, 70);
    assert_eq!((again.created, again.changed.len()), (false, 0));
    assert_eq!(export(&d, person), first);
}

#[test]
fn import_changes_only_fields_changed_since_export() {
    let mut d = device(0xaa);
    let person = import(
        &mut d,
        "BEGIN:VCARD\nVERSION:4.0\nFN:Anna\nORG:Uni\nEMAIL:anna@example.org\nEND:VCARD\n",
        50,
    )
    .contact
    .unwrap();
    let file = export(&d, person);
    let renamed = CardPatch {
        name: Some(Manual::Set("Anna (neu)".into())),
        ..CardPatch::default()
    };
    update_contact(&mut d, person, &renamed, at(60)).unwrap();
    let edited = file.replace("ORG:Uni", "ORG:Firma");
    let r = import(&mut d, &edited, 70);
    assert_eq!(r.changed, vec!["ORG"]);
    let dir_now4 = directory(&d);
    let c = contact_of(&dir_now4, person);
    assert_eq!(
        c.name.unwrap().value,
        "Anna (neu)",
        "the change in the app stays"
    );
    assert_eq!(c.org.unwrap().value, "Firma");
}

#[test]
fn import_email_links_by_hive_id() {
    let mut d = device(0xaa);
    let person = import(
        &mut d,
        "BEGIN:VCARD\nVERSION:4.0\nFN:Anna\nEMAIL:a@example.org\nEMAIL:b@example.org\nEND:VCARD\n",
        50,
    )
    .contact
    .unwrap();
    let file = export(&d, person);
    let c_id = mail(
        &mut d,
        "c@example.org",
        None,
        Direction::Received,
        "ich@example.net",
        "desk",
        at(55),
    );
    merge(&mut d, c_id, person, at(56)).unwrap();
    // Unfold first: dropping one physical line of a folded EMAIL would glue its
    // continuation to the line before.
    let edited: String = file
        .replace("\r\n ", "")
        .split("\r\n")
        .filter(|l| !l.contains("b@example.org"))
        .map(|l| {
            if l.starts_with("FN:") {
                format!("{l}\r\nEMAIL:d@example.org\r\n")
            } else {
                format!("{l}\r\n")
            }
        })
        .collect();
    let r = import(&mut d, &edited, 70);
    assert_eq!((r.split, r.linked), (1, 1));
    let dir = directory(&d);
    let mut addresses: Vec<String> = contact_of(&dir, person)
        .addresses
        .into_iter()
        .map(|a| a.address)
        .collect();
    addresses.sort();
    assert_eq!(
        addresses,
        ["a@example.org", "c@example.org", "d@example.org"]
    );
    let b = hive_contacts::address_id(&key(), &common::addr("b@example.org"), 0);
    assert_eq!(contact_of(&dir, b).id, b, "b is its own contact again");
}

#[test]
fn photo_uri_kept_inline_dropped() {
    let text = "BEGIN:VCARD\nVERSION:4.0\nFN:Anna\nPHOTO:https://example.org/anna.jpg\nPHOTO:data:image/jpeg;base64,AAAA\nEND:VCARD\n";
    let cards = parse_vcard(text).unwrap();
    assert_eq!(cards[0].dropped_photos, 1);
    assert_eq!(cards[0].extra, ["PHOTO:https://example.org/anna.jpg"]);
    let mut d = device(0xaa);
    let person = import(&mut d, text, 50).contact.unwrap();
    let out = export(&d, person);
    assert!(out.contains("PHOTO:https://example.org/anna.jpg"));
    assert!(!out.contains("data:image"));
}

#[test]
fn vcard_invalid_input_rejected() {
    let big = format!(
        "BEGIN:VCARD\nVERSION:4.0\nNOTE:{}\nEND:VCARD\n",
        "x".repeat(MAX_VCARD_BYTES)
    );
    let cases: Vec<(String, VCardError)> = vec![
        (big, VCardError::TooLarge),
        (
            "BEGIN:VCARD\nVERSION:4.0\nFN:Anna\n".into(),
            VCardError::NoEnd,
        ),
        (
            "BEGIN:VCARD\nVERSION:2.1\nFN:Anna\nEND:VCARD\n".into(),
            VCardError::Version("2.1".into()),
        ),
        (
            "BEGIN:VCARD\nVERSION:4.0\nFN:An\u{0}na\nEND:VCARD\n".into(),
            VCardError::ControlCharacters("FN".into()),
        ),
        (
            "BEGIN:VCARD\nVERSION:4.0\nFN:Anna\u{202E}\nEND:VCARD\n".into(),
            VCardError::ControlCharacters("FN".into()),
        ),
        (
            "BEGIN:VCARD\nVERSION:4.0\nX-FOO:a\u{0}b\nEND:VCARD\n".into(),
            VCardError::ControlCharacters("X-FOO".into()),
        ),
        (
            "BEGIN:VCARD\nVERSION:4.0\ngarbage\nEND:VCARD\n".into(),
            VCardError::BadLine(3),
        ),
        ("FN:Anna\n".into(), VCardError::Outside(1)),
        (
            "BEGIN:VCARD\nVERSION:4.0\nX-HIVE-HEADS:zz\nEND:VCARD\n".into(),
            VCardError::Heads,
        ),
    ];
    for (text, want) in cases {
        assert_eq!(parse_vcard(&text), Err(want.clone()), "{want:?}");
    }
    assert_eq!(docs(&device(0xaa)).len(), 0);
}
