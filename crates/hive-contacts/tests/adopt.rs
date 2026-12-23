//! Two devices that worked alone join one Personal space, one after the other.

#![expect(clippy::unwrap_used, reason = "tests")]

mod common;

use common::{
    Device, XorSeal, addr, at, contact_of, day, directory, id, key, never, other_key, space, tag,
};
use hive_contacts::{
    CardPatch, ContactRekey, Direction, HintField, IdKey, Link, Manual, NewPerson, Observation,
    PhonebookEntry, account_key, address_id, conflict_hints, create_person, load_contact, merge,
    observe, sync_phonebook, update_contact,
};
use hive_sync::doc::{Actor, AdoptError, DocStore, MemoryStore, Replica};
use hive_sync::envelope::{
    BundleId, BundleLimits, DeviceId, DocumentId, MemoryRelay, Relay, Space,
};

const OWN: &str = "ich@example.net";
const ANNA: &str = "anna@example.org";

/// A device without a server, with an id key of its own: one mail from Anna in the shared
/// mailbox, her name typed by hand.
fn alone(actor: u8, key: &IdKey, name: &str, hand: &str) -> Device {
    let mut d =
        Replica::new(MemoryStore::new(), XorSeal).with_actor(Space::Local, Actor([actor; 16]));
    let o = Observation {
        address: addr(ANNA),
        name: Some("Anna".into()),
        direction: Direction::Received,
        account: account_key(key, &addr(OWN)),
        device: tag(name),
        at: day(1),
    };
    let anna = observe(&mut d, &Space::Local, key, &o, &never, day(1))
        .unwrap()
        .id;
    let patch = CardPatch {
        name: Some(Manual::Set(hand.into())),
        ..CardPatch::default()
    };
    update_contact(&mut d, anna, &patch, day(2)).unwrap();
    d
}

fn join(d: &mut Device, local: &IdKey, actor: u8) -> hive_sync::doc::Adopted {
    let of_space = key();
    let contacts = ContactRekey::new(local, &of_space, &[addr(OWN)], &never);
    d.adopt_local(&space(), Actor([actor; 16]), &[&contacts], day(5))
        .unwrap()
}

fn sync(d: &mut Device, relay: &mut MemoryRelay, name: &str) {
    let limits = BundleLimits::default();
    while let Some(b) = d
        .next_bundle(&space(), &limits, BundleId::new(at(1), [1; 10]))
        .unwrap()
    {
        let receipt = Relay::accept(relay, &DeviceId(name.into()), &b, at(2)).unwrap();
        d.acknowledge(&receipt).unwrap();
    }
    let pulled = Relay::since(relay, &space(), d.cursor(&space()).unwrap(), 999).unwrap();
    d.apply(&pulled, at(3)).unwrap();
}

/// The required case: both met Anna before there was a server.
#[test]
fn the_same_address_on_two_devices_becomes_one_contact_with_both_values() {
    let mut relay = MemoryRelay::new();
    let mut desk = alone(1, &key(), "desk", "Anna Schmidt");
    let mut phone = alone(2, &other_key(), "phone", "Anna S.");
    // The desk is first: its key becomes the key of the space, its ids stay.
    assert_eq!(join(&mut desk, &key(), 11).moved.len(), 0);
    sync(&mut desk, &mut relay, "desk");
    // The phone joins later and takes the key over.
    let anna = address_id(&key(), &addr(ANNA), 0);
    let old = address_id(&other_key(), &addr(ANNA), 0);
    assert_eq!(
        join(&mut phone, &other_key(), 12).moved,
        [(old, anna)].into()
    );
    sync(&mut phone, &mut relay, "phone");
    sync(&mut desk, &mut relay, "desk");

    for d in [&desk, &phone] {
        assert_eq!(
            d.store().documents(&space()).unwrap(),
            [anna],
            "one document"
        );
        let dir = directory(d);
        assert_eq!(dir.contacts().count(), 1);
        // One mail in one mailbox, fetched by two devices: counted once.
        assert_eq!(contact_of(&dir, anna).received, 1);
        let hints = conflict_hints(d, anna).unwrap();
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].field, HintField::Name);
        let mut names = vec![hints[0].current.clone()];
        names.extend(hints[0].others.clone());
        names.sort();
        assert_eq!(names, ["Anna S.", "Anna Schmidt"]);
    }
    let doc = load_contact(&desk, anna).unwrap();
    assert_eq!(doc, load_contact(&phone, anna).unwrap());
    let account = account_key(&key(), &addr(OWN));
    let seen: Vec<_> = doc
        .observed
        .iter()
        .map(|o| (o.account.as_str(), o.device.as_str()))
        .collect();
    assert_eq!(
        seen,
        [(account.as_str(), "desk"), (account.as_str(), "phone")]
    );
}

#[test]
fn links_follow_the_new_ids() {
    let mut d = alone(2, &other_key(), "phone", "Anna S.");
    let book = [PhonebookEntry {
        key: "k1".into(),
        name: Some("Ben".into()),
        emails: vec!["ben@example.org".into()],
        ..PhonebookEntry::default()
    }];
    let mut new_id = || id(70);
    let dir = hive_contacts::Directory::default();
    sync_phonebook(
        &mut d,
        &dir,
        &Space::Local,
        &other_key(),
        &tag("phone"),
        &book,
        false,
        &mut new_id,
        &never,
        day(3),
    )
    .unwrap();
    let old = |a: &str| address_id(&other_key(), &addr(a), 0);
    let new = |a: &str| address_id(&key(), &addr(a), 0);
    // A person joined to Anna's address entry, and Ben's address entry merged into hers.
    let person = NewPerson {
        id: id(71),
        space: Space::Local,
        card: CardPatch::default(),
        note: String::new(),
    };
    create_person(&mut d, &person, day(3)).unwrap();
    merge(&mut d, id(71), old(ANNA), day(4)).unwrap();
    merge(&mut d, old("ben@example.org"), old(ANNA), day(4)).unwrap();

    let adopted = join(&mut d, &other_key(), 12);
    assert_eq!((adopted.documents, adopted.moved.len()), (4, 2));
    let link = |i: DocumentId| load_contact(&d, i).unwrap().link_manual;
    assert_eq!(link(id(71)), Link::To(new(ANNA)));
    assert_eq!(link(new("ben@example.org")), Link::To(new(ANNA)));
    let ben = load_contact(&d, new("ben@example.org")).unwrap();
    assert_eq!(ben.link_phonebook, Some(id(70)), "a random id stays");
    assert_eq!(ben.updated_at, Some(day(4)), "taking over is no edit");
    assert_eq!(directory(&d).contacts().count(), 1);
}

#[test]
fn a_purged_id_is_not_taken_again() {
    let mut d = alone(2, &other_key(), "phone", "Anna S.");
    let of_space = key();
    let gone = address_id(&of_space, &addr(ANNA), 0);
    let purged = |i: DocumentId| i == gone;
    let contacts = ContactRekey::new(&other_key(), &of_space, &[addr(OWN)], &purged);
    d.adopt_local(&space(), Actor([12; 16]), &[&contacts], day(5))
        .unwrap();
    assert!(d.exists(address_id(&of_space, &addr(ANNA), 1)).unwrap());
}

#[test]
fn a_missing_mailbox_is_named_before() {
    let d = alone(2, &other_key(), "phone", "Anna S.");
    let of_space = key();
    let docs = [load_contact(&d, address_id(&other_key(), &addr(ANNA), 0)).unwrap()];
    let complete = ContactRekey::new(&other_key(), &of_space, &[addr(OWN)], &never);
    assert!(complete.unknown_accounts(&docs).is_empty());
    let without = ContactRekey::new(&other_key(), &of_space, &[], &never);
    let account = account_key(&other_key(), &addr(OWN));
    assert_eq!(
        without.unknown_accounts(&docs),
        [account.as_str().to_owned()].into()
    );
}

#[test]
fn contacts_cannot_be_forgotten() {
    let mut d = alone(2, &other_key(), "phone", "Anna S.");
    let r = d.adopt_local(&space(), Actor([12; 16]), &[], day(5));
    assert!(matches!(r, Err(AdoptError::UnknownKind { .. })), "{r:?}");
}
