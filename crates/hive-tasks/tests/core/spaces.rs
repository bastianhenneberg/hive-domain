//! A store finds documents by id alone and may hold several spaces. Types and settings have the
//! same key in each, so their ids hang on the id key of the space.

use std::collections::BTreeMap;

use hive_sync::doc::{Actor, AdoptError, Adopted, DocView, Edit, Rekey, RekeyError, Value};
use hive_sync::envelope::{DocumentId, Space};
use hive_tasks::{
    IdKey, SettingsPatch, TaskError, TaskPatch, TaskRekey, TypeDef, Types, create_task,
    load_settings, load_types, save_type, settings_id, type_id, update_settings,
};

use crate::depends::{held, waits_for};
use crate::settings::weight;
use crate::types::bill;
use crate::{Device, KEY, TASK, at, change, device, id, key, new_task, raw, task, text, with_task};

const OTHER: IdKey = IdKey([9; 32]);

fn personal() -> Space {
    "personal:hive.example/01a3185c-5000-7101-8101-010101010101"
        .parse()
        .unwrap()
}

fn names(d: &Device, space: &Space) -> Vec<String> {
    let types = load_types(d, space).unwrap();
    types.into_iter().map(|t| t.name).collect()
}

fn due(weight_of_due: i32) -> SettingsPatch {
    SettingsPatch::default().weight("due/max", Some(weight(weight_of_due)))
}

#[test]
fn the_ids_are_frozen_and_hang_on_the_key_of_the_space() {
    // Another id would be another document, and types and settings would be gone.
    assert_eq!(
        settings_id(&KEY).to_string(),
        "9f52e03c-3d83-810b-b178-4efe10a9432d"
    );
    assert_eq!(
        type_id(&KEY, &key("x_bill")).to_string(),
        "a30dd4ec-3049-8a33-b202-6acfba867757"
    );
    assert_ne!(settings_id(&KEY), settings_id(&OTHER));
    assert_ne!(
        type_id(&KEY, &key("x_bill")),
        type_id(&OTHER, &key("x_bill"))
    );
    assert_ne!(type_id(&KEY, &key("x_bill")), type_id(&KEY, &key("x_call")));
}

#[test]
fn each_space_in_a_store_has_its_own_types_and_settings() {
    let team = "teams:hive.example/01a3185c-5000-7202-8202-020202020202"
        .parse()
        .unwrap();
    let other_person = "personal:hive.example/01a3185c-5000-7303-8303-030303030303"
        .parse()
        .unwrap();
    let spaces = [
        (Space::Local, KEY),
        (personal(), IdKey([1; 32])),
        (other_person, IdKey([2; 32])),
        (team, IdKey([3; 32])),
    ];
    let mut d = device(1);
    for ((space, id_key), n) in spaces.iter().zip(1_u8..) {
        d = d.with_actor(space.clone(), Actor([n; 16]));
        let def = TypeDef::new(key("x_bill"), space.to_string());
        save_type(&mut d, space, id_key, &def, at(1)).unwrap();
        update_settings(&mut d, space, id_key, &due(i32::from(n) * 1000), at(2)).unwrap();
    }
    for ((space, id_key), n) in spaces.iter().zip(1..) {
        assert_eq!(names(&d, space), [space.to_string()]);
        let settings = load_settings(&d, space, id_key).unwrap();
        assert_eq!(settings.weights.get("due/max"), Some(weight(n * 1000)));
    }
}

#[test]
fn the_key_of_another_space_reads_and_writes_nothing() {
    let mut d = with_task(1);
    save_type(&mut d, &Space::Local, &KEY, &bill(), at(2)).unwrap();
    update_settings(&mut d, &Space::Local, &KEY, &due(9000), at(3)).unwrap();
    let space = personal();
    let mut d = d.with_actor(space.clone(), Actor([2; 16]));
    let is_refused = |e: &TaskError| matches!(e, TaskError::WrongSpace(_, Space::Local));
    let renamed = TypeDef::new(key("x_bill"), "Elsewhere");
    let saved = save_type(&mut d, &space, &KEY, &renamed, at(4));
    assert!(is_refused(&saved.unwrap_err()));
    let updated = update_settings(&mut d, &space, &KEY, &due(1), at(5));
    assert!(is_refused(&updated.unwrap_err()));
    assert!(is_refused(&load_settings(&d, &space, &KEY).unwrap_err()));
    assert_eq!(names(&d, &Space::Local), ["Bill"]);
    assert_eq!(names(&d, &space), [""; 0]);
    let settings = load_settings(&d, &Space::Local, &KEY).unwrap();
    assert_eq!(settings.weights.get("due/max"), Some(weight(9000)));
}

/// Two devices made a type and settings before either had a server. The first brings its key
/// into the space, the second takes it over: afterwards both have one of each.
#[test]
fn the_second_device_joins_the_types_and_settings_of_the_first() {
    let space = personal();
    let [mut first, mut second] = [(1, KEY, 9000), (2, OTHER, 0)].map(|(actor, own, due_max)| {
        let mut d = with_task(actor);
        save_type(&mut d, &Space::Local, &own, &bill(), at(2)).unwrap();
        let patch = if due_max > 0 {
            due(due_max)
        } else {
            SettingsPatch::default().urgency_enabled(false)
        };
        update_settings(&mut d, &Space::Local, &own, &patch, at(3)).unwrap();
        let adopted = d
            .adopt_local(
                &space,
                Actor([actor + 10; 16]),
                &[&TaskRekey::new(&KEY)],
                at(4),
            )
            .unwrap();
        let moved = [
            (settings_id(&own), settings_id(&KEY)),
            (type_id(&own, &key("x_bill")), type_id(&KEY, &key("x_bill"))),
        ];
        if own == KEY {
            assert!(adopted.moved.is_empty());
        } else {
            assert_eq!(adopted.moved, moved.into());
        }
        assert_eq!(adopted.not_moved, []);
        d
    });
    for doc in [settings_id(&KEY), type_id(&KEY, &key("x_bill"))] {
        let (from_first, from_second) =
            (first.snapshot(doc).unwrap(), second.snapshot(doc).unwrap());
        first.apply_snapshot(&space, doc, &from_second).unwrap();
        second.apply_snapshot(&space, doc, &from_first).unwrap();
    }
    for d in [&first, &second] {
        assert_eq!(load_types(d, &space).unwrap(), [bill()]);
        let settings = load_settings(d, &space, &KEY).unwrap();
        assert!(!settings.urgency_enabled);
        assert_eq!(settings.weights.get("due/max"), Some(weight(9000)));
    }
}

/// Each device names a server as it knows it, and the primary space with or without its id. The
/// key of the space is the same on both, and so is the document.
#[test]
fn devices_that_name_the_space_differently_share_types_and_settings() {
    let names_of_one_space = [
        "personal:hive.example",
        "personal:hive.example:8443",
        "personal:hive.example/01a3185c-5000-7101-8101-010101010101",
        "personal:hive.example:8443/01a3185c-5000-7101-8101-010101010101",
    ];
    let spaces = names_of_one_space.map(|name| name.parse::<Space>().unwrap());
    for (here, there) in spaces.iter().zip(spaces.iter().skip(1)) {
        let mut a = device(1).with_actor(here.clone(), Actor([3; 16]));
        let mut b = device(2).with_actor(there.clone(), Actor([4; 16]));
        update_settings(&mut a, here, &KEY, &due(9000), at(1)).unwrap();
        save_type(&mut a, here, &KEY, &bill(), at(2)).unwrap();
        let off = SettingsPatch::default().urgency_enabled(false);
        update_settings(&mut b, there, &KEY, &off, at(3)).unwrap();
        for doc in [settings_id(&KEY), type_id(&KEY, &key("x_bill"))] {
            let from_a = a.snapshot(doc).unwrap();
            b.apply_snapshot(there, doc, &from_a).unwrap();
        }
        let from_b = b.snapshot(settings_id(&KEY)).unwrap();
        a.apply_snapshot(here, settings_id(&KEY), &from_b).unwrap();
        for (d, space) in [(&a, here), (&b, there)] {
            let settings = load_settings(d, space, &KEY).unwrap();
            assert!(!settings.urgency_enabled);
            assert_eq!(settings.weights.get("due/max"), Some(weight(9000)));
            assert_eq!(names(d, space), ["Bill"]);
        }
    }
}

/// Once the first device has brought its key into the space, `local` needs one of its own.
#[test]
fn local_needs_a_new_key_after_its_own_went_into_a_space() {
    let space = personal();
    let mut d = device(1);
    update_settings(&mut d, &Space::Local, &KEY, &due(9000), at(1)).unwrap();
    d.adopt_local(&space, Actor([5; 16]), &[&TaskRekey::new(&KEY)], at(2))
        .unwrap();
    let refused = load_settings(&d, &Space::Local, &KEY).unwrap_err();
    assert!(matches!(&refused, TaskError::WrongSpace(_, s) if *s == space));
    let fresh = load_settings(&d, &Space::Local, &OTHER).unwrap();
    assert_eq!(fresh.weights.get("due/max"), None);
    update_settings(&mut d, &Space::Local, &OTHER, &due(1000), at(3)).unwrap();
    let joined = load_settings(&d, &space, &KEY).unwrap();
    assert_eq!(joined.weights.get("due/max"), Some(weight(9000)));
}

/// Another module whose documents get other ids, as contacts do.
struct Moves(DocumentId, DocumentId);

impl Rekey for Moves {
    fn kinds(&self) -> &[&str] {
        &["contact"]
    }

    fn new_id(&self, view: &DocView) -> Result<Option<DocumentId>, RekeyError> {
        Ok((view.id() == self.0).then_some(self.1))
    }

    fn rewrite(
        &self,
        _view: &DocView,
        _moved: &BTreeMap<DocumentId, DocumentId>,
    ) -> Result<Vec<Edit>, RekeyError> {
        Ok(Vec::new())
    }
}

const MOVED: u8 = 50;
const STAYS: u8 = 51;
const NEW: u8 = 52;

/// A task that refers to a contact in `data/x_bill/who`, in a space with two contacts.
fn with_contacts() -> Device {
    let mut d = with_task(1);
    for n in [MOVED, STAYS] {
        let name = [Edit::set("name", text("Anna"))];
        d.create(&Space::Local, "contact", 1, id(n), &name, at(1))
            .unwrap();
    }
    raw(&mut d, "data/x_bill/who", text(&contact(MOVED)), 2);
    d
}

fn contact(n: u8) -> String {
    format!("contact:{}", id(n))
}

fn adopt(d: &mut Device) -> Result<Adopted, AdoptError> {
    let contacts = Moves(id(MOVED), id(NEW));
    let modules: [&dyn Rekey; 2] = [&TaskRekey::new(&KEY), &contacts];
    d.adopt_local(&personal(), Actor([5; 16]), &modules, at(9))
}

#[test]
fn what_a_task_refers_to_is_followed_when_it_moves() {
    let mut d = with_contacts();
    raw(&mut d, "origin", text(&contact(MOVED)), 3);
    let as_it_was = [
        ("data/x_bill/other", contact(STAYS)),
        ("data/x_bill/mail", format!("mid:{}", id(MOVED))),
        ("data/x_bill/bare", id(MOVED).to_string()),
        ("data/x_bill/note", format!("see {}", contact(MOVED))),
        ("title", contact(MOVED)),
    ];
    for (field, value) in &as_it_was {
        raw(&mut d, field, text(value), 4);
    }
    let adopted = adopt(&mut d).unwrap();
    assert_eq!(adopted.moved, [(id(MOVED), id(NEW))].into());
    let view = d.view(id(TASK)).unwrap();
    for field in ["origin", "data/x_bill/who"] {
        assert_eq!(view.value(field), Some(text(&contact(NEW))), "{field}");
    }
    for (field, value) in &as_it_was {
        assert_eq!(view.value(field), Some(text(value)), "{field}");
    }
}

/// Even if what follows the scheme is the id of a document that moves.
#[test]
fn a_mail_a_task_came_from_is_never_rewritten() {
    let moved = id(MOVED);
    for mail in [
        format!("mid:{moved}"),
        format!("MID:{moved}"),
        format!("mid:{moved}/part"),
        format!("mail-sha256:{moved}"),
        "mail-unlinked:unknown".to_owned(),
        format!("mail-unlinked:{moved}"),
        format!("Mail-Unlinked:{moved}"),
    ] {
        let mut d = with_contacts();
        for field in ["origin", "data/x_bill/mail"] {
            raw(&mut d, field, text(&mail), 3);
        }
        adopt(&mut d).unwrap();
        let view = d.view(id(TASK)).unwrap();
        for field in ["origin", "data/x_bill/mail"] {
            assert_eq!(view.value(field), Some(text(&mail)), "{field}");
        }
        assert_eq!(view.value("data/x_bill/who"), Some(text(&contact(NEW))));
    }
}

/// Rather than leave a reference to nothing behind or write what this version must not.
#[test]
fn a_task_of_a_newer_schema_that_would_have_to_follow_stops_the_adoption() {
    let mut d = with_contacts();
    raw(&mut d, "schema", Value::Int(2), 3);
    assert!(matches!(
        adopt(&mut d).unwrap_err(),
        AdoptError::Rekey { document, .. } if document == id(TASK)
    ));
    assert!(d.exists(id(MOVED)).unwrap());
    raw(&mut d, "data/x_bill/who", text(&contact(STAYS)), 4);
    adopt(&mut d).unwrap();
}

#[test]
fn who_waits_for_whom_is_the_same_in_the_new_space() {
    let types = Types::standard();
    let mut d = with_contacts();
    for n in [3, 4] {
        create_task(&mut d, &new_task(n), &types, at(3)).unwrap();
    }
    let patch = waits_for(3).depends_on(id(4), true).next(true);
    change(&mut d, &patch, &types, 4);
    let before = (task(&d).depends_on, held(&d, [TASK, 3, 4]));
    assert_eq!(before.1, [(true, false), (false, true), (false, true)]);
    adopt(&mut d).unwrap();
    assert_eq!((task(&d).depends_on, held(&d, [TASK, 3, 4])), before);
    assert!(task(&d).next);
}

/// Tasks keep their ids today. Should one ever get another, nothing may point to where it was.
#[test]
fn a_list_a_parent_and_tasks_to_wait_for_are_followed() {
    let mut d = with_task(1);
    let patch = TaskPatch::default()
        .parent_id(Some(id(20)))
        .depends_on(id(20), true)
        .depends_on(id(21), true)
        .depends_on(id(22), true);
    change(&mut d, &patch, &Types::standard(), 2);
    let rekey = TaskRekey::new(&KEY);
    // 21 takes the id 20 had. The list has id 1.
    let moved = [(20, 30), (21, 20), (1, 31), (TASK, 32)].map(|(old, new)| (id(old), id(new)));
    let edits = rekey
        .rewrite(&d.view(id(TASK)).unwrap(), &moved.into())
        .unwrap();
    d.edit(id(TASK), &edits, at(3)).unwrap();
    let t = task(&d);
    assert_eq!((t.list_id, t.parent_id), (Some(id(31)), Some(id(30))));
    assert_eq!(t.depends_on, [id(30), id(20), id(22)].into());
    // What it no longer waits for does not come back.
    change(
        &mut d,
        &TaskPatch::default().depends_on(id(22), false),
        &Types::standard(),
        4,
    );
    let moved = [(id(22), id(40))].into();
    let edits = rekey.rewrite(&d.view(id(TASK)).unwrap(), &moved).unwrap();
    assert_eq!(edits, []);
}

#[test]
fn a_task_of_a_newer_schema_waits_for_what_stays_or_stops_the_adoption() {
    let mut d = with_task(1);
    change(&mut d, &waits_for(3), &Types::standard(), 2);
    raw(&mut d, "schema", Value::Int(2), 3);
    let view = d.view(id(TASK)).unwrap();
    let rekey = TaskRekey::new(&KEY);
    let stays = [(id(4), id(5))].into();
    assert_eq!(rekey.rewrite(&view, &stays).unwrap(), []);
    let moves = [(id(3), id(5))].into();
    assert!(rekey.rewrite(&view, &moves).is_err());
}
