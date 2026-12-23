//! Two devices over the relay: duplicates, merge and split, counts, sources, trash.

mod common;

use common::{
    Pair, account, addr, at, contact_of, day, device, directory, docs, id, key, mail, never,
    other_key, space, tag,
};
use hive_contacts::{
    CardPatch, Direction, DirectoryHint, HintField, Manual, Observation, PhonebookEntry, Resolved,
    Source, account_key, address_id, conflict_hints, load_contact, merge, observe, restore, split,
    sync_phonebook, trash, update_contact,
};
use hive_sync::doc::{Edit, Value};
use hive_sync::envelope::DocumentId;

const OWN: &str = "ich@example.net";
const OWN2: &str = "privat@example.com";

fn name(s: &str) -> CardPatch {
    CardPatch {
        name: Some(Manual::Set(s.into())),
        ..CardPatch::default()
    }
}

fn ids(start: u8) -> impl FnMut() -> DocumentId {
    let mut n = start;
    move || {
        n += 1;
        id(n)
    }
}

fn entry(k: &str, n: &str, emails: &[&str]) -> PhonebookEntry {
    PhonebookEntry {
        key: k.into(),
        name: Some(n.into()),
        emails: emails.iter().map(|e| (*e).to_owned()).collect(),
        ..PhonebookEntry::default()
    }
}

#[test]
fn same_address_offline_on_two_devices_is_one_contact() {
    let mut p = Pair::new();
    let a = mail(
        &mut p.desk,
        "anna@example.org",
        Some("Anna"),
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    let b = mail(
        &mut p.phone,
        "ANNA@Example.org",
        Some("Anna M."),
        Direction::Received,
        OWN,
        "phone",
        day(2),
    );
    assert_eq!(a, b, "both devices derive the same id");
    p.sync();
    let dir = p.same();
    assert_eq!(docs(&p.desk).len(), 1, "one document, not two");
    let doc = load_contact(&p.desk, a).unwrap();
    assert_eq!(doc.observed.len(), 2, "observations of both devices");
    assert_eq!(dir.rows().len(), 1);
    let c = contact_of(&dir, a);
    assert_eq!(c.received, 1, "same mailbox: the most one device saw");
    assert_eq!(c.name.unwrap().value, "Anna M.");
    assert_eq!(conflict_hints(&p.desk, a).unwrap().len(), 0);
}

#[test]
fn two_keys_same_address_grouped_on_read() {
    let mut d = device(0xaa);
    let first = mail(
        &mut d,
        "anna@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    let o = Observation {
        address: addr("anna@example.org"),
        name: None,
        direction: Direction::Received,
        account: account_key(&other_key(), &addr(OWN)),
        device: tag("desk"),
        at: day(2),
    };
    let second = observe(&mut d, &space(), &other_key(), &o, &never, day(2))
        .unwrap()
        .id;
    assert_ne!(first, second);
    let dir = directory(&d);
    assert_eq!(dir.rows().len(), 1);
    let c = contact_of(&dir, second);
    assert_eq!(c.id, contact_of(&dir, first).id);
    assert_eq!(c.addresses[0].ids.len(), 2);
    let before = load_contact(&d, second).unwrap().heads;
    mail(
        &mut d,
        "anna@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(3),
    );
    assert_eq!(
        load_contact(&d, second).unwrap().heads,
        before,
        "only the canonical entry is written"
    );
}

#[test]
fn counts_and_last_seen_survive_two_devices() {
    let mut p = Pair::new();
    for d in 1..=3 {
        mail(
            &mut p.desk,
            "anna@example.org",
            Some("Anna"),
            Direction::Received,
            OWN,
            "desk",
            day(d),
        );
    }
    for d in 1..=2 {
        mail(
            &mut p.phone,
            "anna@example.org",
            Some("Anna"),
            Direction::Received,
            OWN,
            "phone",
            day(d),
        );
    }
    mail(
        &mut p.phone,
        "anna@example.org",
        Some("Anna S."),
        Direction::Sent,
        OWN,
        "phone",
        day(5),
    );
    for d in 1..=4 {
        mail(
            &mut p.phone,
            "anna@example.org",
            None,
            Direction::Received,
            OWN2,
            "phone",
            day(d),
        );
    }
    p.sync();
    let dir = p.same();
    let c = contact_of(&dir, address_id(&key(), &addr("anna@example.org"), 0));
    assert_eq!(c.received, 3 + 4, "max per mailbox, summed over mailboxes");
    assert_eq!(c.sent, 1);
    assert_eq!(c.last, Some(day(5)));
    assert_eq!(c.name.unwrap().value, "Anna S.");
}

#[test]
fn merge_and_split_are_reversible() {
    let mut d = device(0xaa);
    let a = mail(
        &mut d,
        "anna@work.example",
        Some("Anna W."),
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    let b = mail(
        &mut d,
        "anna@home.example",
        None,
        Direction::Sent,
        OWN,
        "desk",
        day(2),
    );
    update_contact(&mut d, b, &name("Anna Home"), at(10)).unwrap();
    let dir_now0 = directory(&d);
    let before_a = contact_of(&dir_now0, a);
    let dir_now1 = directory(&d);
    let before_b = contact_of(&dir_now1, b);
    merge(&mut d, b, a, at(11)).unwrap();
    let dir = directory(&d);
    let merged = contact_of(&dir, b);
    assert_eq!(merged.id, a);
    assert_eq!(merged.addresses.len(), 2);
    assert_eq!(merged.name.as_ref().unwrap().value, "Anna Home");
    assert_eq!((merged.sent, merged.received), (1, 1));
    split(&mut d, &dir, b, at(12)).unwrap();
    let dir = directory(&d);
    let (after_a, after_b) = (contact_of(&dir, a), contact_of(&dir, b));
    assert_eq!(after_b.id, b);
    assert_eq!(
        (after_a.addresses, after_a.name),
        (before_a.addresses, before_a.name)
    );
    assert_eq!(
        (after_b.addresses, after_b.name),
        (before_b.addresses, before_b.name)
    );
}

#[test]
fn concurrent_opposite_merges_have_one_root() {
    let mut p = Pair::new();
    let a = mail(
        &mut p.desk,
        "a@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    let b = mail(
        &mut p.desk,
        "b@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    p.sync();
    merge(&mut p.desk, a, b, at(20)).unwrap();
    merge(&mut p.phone, b, a, at(21)).unwrap();
    p.sync();
    let dir = p.same();
    let c = contact_of(&dir, a);
    assert_eq!(c.id, a.min(b));
    assert_eq!(contact_of(&dir, b).id, c.id);
    assert_eq!(c.hints, vec![DirectoryHint::LinkLoop]);
    assert_eq!(dir.contacts().count(), 1);
}

#[test]
fn references_resolve_through_merge_and_trash() {
    let mut d = device(0xaa);
    let a = mail(
        &mut d,
        "a@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    let b = mail(
        &mut d,
        "b@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    merge(&mut d, b, a, at(10)).unwrap();
    let dir_now2 = directory(&d);
    assert_eq!(contact_of(&dir_now2, b).id, a);
    let dir_now3 = directory(&d);
    trash(&mut d, &dir_now3, a, "bastian", at(11)).unwrap();
    let dir = directory(&d);
    assert_eq!(dir.resolve(a), Resolved::Trashed);
    assert_eq!(dir.resolve(b), Resolved::Trashed);
    assert_eq!(dir.resolve(id(99)), Resolved::Unknown);
    restore(&mut d, &dir, a, at(12)).unwrap();
    let dir = directory(&d);
    assert_eq!(contact_of(&dir, b).id, a);
    assert_eq!(contact_of(&dir, a).addresses.len(), 2);
}

#[test]
fn manual_beats_phonebook_beats_mail() {
    let mut d = device(0xbb);
    let a = mail(
        &mut d,
        "anna@example.org",
        Some("A. Schmidt"),
        Direction::Received,
        OWN,
        "phone",
        day(1),
    );
    let entries = [entry("k1", "Anna Schmidt", &["anna@example.org"])];
    let dir_now4 = directory(&d);
    sync_phonebook(
        &mut d,
        &dir_now4,
        &space(),
        &key(),
        &tag("phone"),
        &entries,
        true,
        &mut ids(50),
        &never,
        at(10),
    )
    .unwrap();
    let dir_now5 = directory(&d);
    let shown = contact_of(&dir_now5, a).name.unwrap();
    assert_eq!(
        (shown.value.as_str(), shown.source),
        ("Anna Schmidt", Source::Phonebook("phone".into()))
    );
    update_contact(&mut d, a, &name("Anna (Uni)"), at(11)).unwrap();
    let dir_now6 = directory(&d);
    let shown = contact_of(&dir_now6, a).name.unwrap();
    assert_eq!(
        (shown.value.as_str(), shown.source),
        ("Anna (Uni)", Source::Manual)
    );
    let inherit = CardPatch {
        name: Some(Manual::Inherit),
        ..CardPatch::default()
    };
    update_contact(&mut d, a, &inherit, at(12)).unwrap();
    let dir_now7 = directory(&d);
    assert_eq!(contact_of(&dir_now7, a).name.unwrap().value, "Anna Schmidt");
    let dir_now8 = directory(&d);
    sync_phonebook(
        &mut d,
        &dir_now8,
        &space(),
        &key(),
        &tag("phone"),
        &[],
        true,
        &mut ids(60),
        &never,
        at(13),
    )
    .unwrap();
    let dir_now9 = directory(&d);
    let shown = contact_of(&dir_now9, a).name.unwrap();
    assert_eq!(
        (shown.value.as_str(), shown.source),
        ("A. Schmidt", Source::Mail)
    );
}

#[test]
fn phonebook_sync_never_overwrites_manual() {
    let mut d = device(0xbb);
    let mut entries = [entry("k1", "Anna", &["anna@example.org"])];
    entries[0].org = Some("Firma X".into());
    let dir_now10 = directory(&d);
    sync_phonebook(
        &mut d,
        &dir_now10,
        &space(),
        &key(),
        &tag("phone"),
        &entries,
        true,
        &mut ids(50),
        &never,
        at(10),
    )
    .unwrap();
    let person = directory(&d).by_phonebook_ref("phone", "k1").unwrap().id;
    let org = CardPatch {
        org: Some(Manual::Set("Uni".into())),
        ..CardPatch::default()
    };
    update_contact(&mut d, person, &org, at(11)).unwrap();
    entries[0].org = Some("Firma Y".into());
    let dir_now11 = directory(&d);
    let report = sync_phonebook(
        &mut d,
        &dir_now11,
        &space(),
        &key(),
        &tag("phone"),
        &entries,
        true,
        &mut ids(60),
        &never,
        at(12),
    )
    .unwrap();
    assert_eq!((report.created, report.updated), (0, 1));
    let doc = load_contact(&d, person).unwrap();
    assert_eq!(doc.manual.org.as_deref(), Some("Uni"));
    assert_eq!(doc.phonebook[0].card.org.as_deref(), Some("Firma Y"));
    let dir_now12 = directory(&d);
    let c = contact_of(&dir_now12, person);
    assert_eq!(
        (c.org.unwrap().value.as_str(), c.addresses.len()),
        ("Uni", 1)
    );
}

#[test]
fn phone_contact_deleted_withdraws_only_phonebook_data() {
    let mut d = device(0xbb);
    let beides = mail(
        &mut d,
        "beides@example.org",
        None,
        Direction::Received,
        OWN,
        "phone",
        day(1),
    );
    let entries = [
        entry("p1", "Nur Buch", &["buch@example.org"]),
        entry("p2", "Beides", &["beides@example.org"]),
    ];
    let dir_now13 = directory(&d);
    sync_phonebook(
        &mut d,
        &dir_now13,
        &space(),
        &key(),
        &tag("phone"),
        &entries,
        true,
        &mut ids(50),
        &never,
        at(10),
    )
    .unwrap();
    let dir = directory(&d);
    let (p1, p2) = (
        dir.by_phonebook_ref("phone", "p1").unwrap().id,
        dir.by_phonebook_ref("phone", "p2").unwrap().id,
    );
    let buch = address_id(&key(), &addr("buch@example.org"), 0);
    let title = CardPatch {
        title: Some(Manual::Set("Chef".into())),
        ..CardPatch::default()
    };
    update_contact(&mut d, p2, &title, at(11)).unwrap();
    let dir_now14 = directory(&d);
    let report = sync_phonebook(
        &mut d,
        &dir_now14,
        &space(),
        &key(),
        &tag("phone"),
        &[],
        true,
        &mut ids(60),
        &never,
        at(12),
    )
    .unwrap();
    assert_eq!((report.withdrawn, report.trashed), (2, 2));
    let dir = directory(&d);
    assert_eq!(dir.resolve(p1), Resolved::Trashed);
    assert_eq!(dir.resolve(buch), Resolved::Trashed);
    assert_eq!(
        dir.doc(p1).unwrap().deleted_by.as_deref(),
        Some("phonebook")
    );
    assert_eq!(contact_of(&dir, p2).title.unwrap().value, "Chef");
    let kept = contact_of(&dir, beides);
    assert_eq!(kept.received, 1);
    assert_eq!(dir.doc(beides).unwrap().link_phonebook, None);
    let p2doc = dir.doc(p2).unwrap();
    assert!(
        p2doc
            .phonebook
            .iter()
            .all(|s| !s.is_active() && s.card.name.is_none())
    );
}

#[test]
fn two_phones_same_contact_one_group() {
    let mut p = Pair::new();
    let dir_now15 = directory(&p.desk);
    sync_phonebook(
        &mut p.desk,
        &dir_now15,
        &space(),
        &key(),
        &tag("phone2"),
        &[entry("a", "Anna", &["anna@example.org"])],
        true,
        &mut ids(60),
        &never,
        at(10),
    )
    .unwrap();
    let dir_now16 = directory(&p.phone);
    sync_phonebook(
        &mut p.phone,
        &dir_now16,
        &space(),
        &key(),
        &tag("phone"),
        &[entry("b", "Anna S.", &["anna@example.org"])],
        true,
        &mut ids(70),
        &never,
        at(11),
    )
    .unwrap();
    p.sync();
    let dir = p.same();
    let c = contact_of(&dir, address_id(&key(), &addr("anna@example.org"), 0));
    assert_eq!(contact_of(&dir, id(61)).id, c.id);
    assert_eq!(contact_of(&dir, id(71)).id, c.id);
    assert_eq!(dir.rows().len(), 1);
}

#[test]
fn delete_vs_edit_keeps_both() {
    let mut p = Pair::new();
    let a = mail(
        &mut p.desk,
        "anna@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    p.sync();
    let dir_now17 = directory(&p.desk);
    trash(&mut p.desk, &dir_now17, a, "bastian", at(20)).unwrap();
    update_contact(&mut p.phone, a, &name("Neu"), at(21)).unwrap();
    p.sync();
    let dir = p.same();
    assert_eq!(dir.resolve(a), Resolved::Trashed);
    let doc = dir.doc(a).unwrap();
    assert_eq!(
        (doc.deleted_at, doc.manual.name.as_deref()),
        (Some(at(20)), Some("Neu"))
    );
    restore(&mut p.desk, &dir, a, at(22)).unwrap();
    let dir_now18 = directory(&p.desk);
    assert_eq!(contact_of(&dir_now18, a).name.unwrap().value, "Neu");
}

#[test]
fn observing_trashed_address_adds_nothing() {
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
    let dir_now19 = directory(&d);
    trash(&mut d, &dir_now19, a, "bastian", at(10)).unwrap();
    let before = load_contact(&d, a).unwrap();
    let o = Observation {
        address: addr("anna@example.org"),
        name: Some("Anna".into()),
        direction: Direction::Received,
        account: account(OWN),
        device: tag("desk"),
        at: day(2),
    };
    let r = observe(&mut d, &space(), &key(), &o, &never, day(2)).unwrap();
    assert_eq!((r.id, r.created, r.recorded), (a, false, false));
    assert_eq!(load_contact(&d, a).unwrap(), before);
}

#[test]
fn old_app_keeps_new_field() {
    let mut p = Pair::new();
    let a = mail(
        &mut p.desk,
        "anna@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    p.desk
        .edit(
            a,
            &[
                Edit::set("manual/pronouns", Value::Str("sie".into())),
                Edit::set("obs2/x", Value::Int(1)),
            ],
            at(10),
        )
        .unwrap();
    p.sync();
    update_contact(&mut p.phone, a, &name("Anna"), at(11)).unwrap();
    p.sync();
    let doc = load_contact(&p.desk, a).unwrap();
    assert_eq!(
        doc.extra.get("manual/pronouns"),
        Some(&Value::Str("sie".into()))
    );
    assert_eq!(doc.extra.get("obs2/x"), Some(&Value::Int(1)));
    assert_eq!(doc.manual.name.as_deref(), Some("Anna"));
}

#[test]
fn higher_schema_major_is_read_only() {
    let mut d = device(0xaa);
    d.create(
        &space(),
        "contact",
        2,
        id(5),
        &[Edit::set("manual/name", Value::Str("Zukunft".into()))],
        at(1),
    )
    .unwrap();
    let doc = load_contact(&d, id(5)).unwrap();
    assert!(doc.read_only());
    let dir_now20 = directory(&d);
    assert_eq!(contact_of(&dir_now20, id(5)).name.unwrap().value, "Zukunft");
    let err = update_contact(&mut d, id(5), &name("Heute"), at(2)).unwrap_err();
    assert!(
        matches!(err, hive_contacts::ContactError::ReadOnly(_, 2)),
        "{err:?}"
    );
}

#[test]
fn conflict_hint_for_name_on_two_devices() {
    let mut p = Pair::new();
    let a = mail(
        &mut p.desk,
        "anna@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    p.sync();
    update_contact(&mut p.desk, a, &name("Anna A"), at(20)).unwrap();
    update_contact(&mut p.phone, a, &name("Anna B"), at(21)).unwrap();
    p.sync();
    let hints = conflict_hints(&p.desk, a).unwrap();
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0].field, HintField::Name);
    let mut both = vec![hints[0].current.clone(), hints[0].others[0].clone()];
    both.sort();
    assert_eq!(both, ["Anna A", "Anna B"]);
    assert_eq!(conflict_hints(&p.phone, a).unwrap(), hints);
}

#[test]
fn purged_id_gets_next_generation() {
    let mut p = Pair::new();
    let anna = addr("anna@example.org");
    let gone = address_id(&key(), &anna, 0);
    let purged = move |i: DocumentId| i == gone;
    let o = |device: &str| Observation {
        address: anna.clone(),
        name: None,
        direction: Direction::Received,
        account: account(OWN),
        device: tag(device),
        at: day(1),
    };
    let a = observe(&mut p.desk, &space(), &key(), &o("desk"), &purged, day(1))
        .unwrap()
        .id;
    let b = observe(&mut p.phone, &space(), &key(), &o("phone"), &purged, day(1))
        .unwrap()
        .id;
    assert_eq!(a, address_id(&key(), &anna, 1));
    assert_eq!(a, b);
    p.sync();
    assert_eq!(docs(&p.desk).len(), 1);
}

#[test]
fn same_account_on_two_devices_counts_max() {
    // RustyMail's accounts.id differs per device; the account key comes from the address.
    let mut p = Pair::new();
    for d in 1..=3 {
        mail(
            &mut p.desk,
            "anna@example.org",
            None,
            Direction::Received,
            OWN,
            "desk",
            day(d),
        );
    }
    for d in 1..=2 {
        mail(
            &mut p.phone,
            "anna@example.org",
            None,
            Direction::Received,
            OWN,
            "phone",
            day(d),
        );
    }
    p.sync();
    let dir = p.same();
    let a = address_id(&key(), &addr("anna@example.org"), 0);
    assert_eq!(
        contact_of(&dir, a).received,
        3,
        "the most one device saw, not 5"
    );
    let doc = dir.doc(a).unwrap();
    assert_eq!(doc.observed.len(), 2);
    assert!(
        doc.observed
            .iter()
            .all(|o| o.account == account(OWN).as_str())
    );
}

#[test]
fn late_device_local_entries_fall_back_to_read_grouping() {
    let mut p = Pair::new();
    // The phone worked alone first, with its own local key.
    let o = Observation {
        address: addr("anna@example.org"),
        name: Some("Anna".into()),
        direction: Direction::Received,
        account: account_key(&other_key(), &addr(OWN)),
        device: tag("phone"),
        at: day(1),
    };
    let old = observe(&mut p.phone, &space(), &other_key(), &o, &never, day(1))
        .unwrap()
        .id;
    // The desk connected first: its local key became the key of the space.
    let canonical = mail(
        &mut p.desk,
        "anna@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(2),
    );
    assert_ne!(old, canonical);
    p.sync();
    let dir = p.same();
    assert_eq!(docs(&p.desk).len(), 2);
    assert_eq!(dir.contacts().count(), 1);
    assert_eq!(dir.rows().len(), 1);
    // From now on the phone uses the key of the space.
    let before = load_contact(&p.phone, old).unwrap().heads;
    let new = mail(
        &mut p.phone,
        "anna@example.org",
        None,
        Direction::Received,
        OWN,
        "phone",
        day(3),
    );
    assert_eq!(new, canonical);
    assert_eq!(load_contact(&p.phone, old).unwrap().heads, before);
    p.sync();
    let dir = p.same();
    assert_eq!(contact_of(&dir, old).id, contact_of(&dir, canonical).id);
}
