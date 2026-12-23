//! Input checks: what a person or a model types is checked the same way.

mod common;

use common::{at, day, device, directory, key, mail, never, space, tag};
use hive_contacts::{
    CardPatch, ContactError, Direction, Manual, Observation, PhonebookEntry, Tag, load_contact,
    observe, set_note, sync_phonebook, trash, update_contact,
};

const OWN: &str = "ich@example.net";

fn set(field: &str, v: &str) -> CardPatch {
    let m = Some(Manual::Set(v.to_owned()));
    match field {
        "name" => CardPatch {
            name: m,
            ..CardPatch::default()
        },
        "n" => CardPatch {
            n: m,
            ..CardPatch::default()
        },
        "org" => CardPatch {
            org: m,
            ..CardPatch::default()
        },
        _ => CardPatch {
            title: m,
            ..CardPatch::default()
        },
    }
}

#[test]
fn invalid_input_rejected() {
    let mut d = device(0xaa);
    let a = mail(
        &mut d,
        "anna@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    let before = load_contact(&d, a).unwrap();
    for field in ["name", "n", "org", "title"] {
        for bad in ["An\u{0}na", "Anna\u{202E}", "a\nb"] {
            let err = update_contact(&mut d, a, &set(field, bad), at(10)).unwrap_err();
            assert!(
                matches!(err, ContactError::ControlCharacters(f) if f == field),
                "{field} {bad:?}: {err:?}"
            );
        }
        let err = update_contact(&mut d, a, &set(field, &"x".repeat(401)), at(10)).unwrap_err();
        assert!(
            matches!(err, ContactError::TooLong(f) if f == field),
            "{field}: {err:?}"
        );
    }
    let err = update_contact(&mut d, a, &set("name", &"x".repeat(201)), at(10)).unwrap_err();
    assert!(matches!(err, ContactError::TooLong("name")), "{err:?}");
    for bad in ["a\u{0}", "a\u{202E}"] {
        assert!(matches!(
            set_note(&mut d, a, bad, at(10)),
            Err(ContactError::ControlCharacters("note"))
        ));
    }
    assert!(matches!(
        set_note(&mut d, a, &"x".repeat(10_001), at(10)),
        Err(ContactError::TooLong("note"))
    ));
    let dir_now0 = directory(&d);
    assert!(matches!(
        trash(&mut d, &dir_now0, a, "bas\u{0}tian", at(10)),
        Err(ContactError::ControlCharacters("deleted_by"))
    ));
    let entry = PhonebookEntry {
        key: "k\u{202E}1".into(),
        emails: vec!["b@example.org".into()],
        ..PhonebookEntry::default()
    };
    let mut new_id = || common::id(77);
    let dir_now1 = directory(&d);
    let err = sync_phonebook(
        &mut d,
        &dir_now1,
        &space(),
        &key(),
        &tag("phone"),
        &[entry],
        true,
        &mut new_id,
        &never,
        at(10),
    )
    .unwrap_err();
    assert!(
        matches!(err, ContactError::ControlCharacters("key")),
        "{err:?}"
    );
    for bad in ["", "a b", "ä", &"x".repeat(33), "a/b"] {
        assert!(Tag::new(bad).is_err(), "{bad:?}");
    }
    assert!(Tag::new("phone-2_A").is_ok());
    assert_eq!(load_contact(&d, a).unwrap(), before, "nothing was written");
    assert_eq!(common::docs(&d).len(), 1);
}

#[test]
fn bad_mail_name_dropped_address_kept() {
    let mut d = device(0xaa);
    let o = Observation {
        address: common::addr("anna@example.org"),
        name: Some("Anna\u{202E}gnaw".into()),
        direction: Direction::Received,
        account: common::account(OWN),
        device: tag("desk"),
        at: day(1),
    };
    let id = observe(&mut d, &space(), &key(), &o, &never, day(1))
        .unwrap()
        .id;
    let doc = load_contact(&d, id).unwrap();
    assert_eq!(doc.address.as_deref(), Some("anna@example.org"));
    assert_eq!(
        (doc.observed[0].received, doc.observed[0].name.clone()),
        (1, None)
    );
}
