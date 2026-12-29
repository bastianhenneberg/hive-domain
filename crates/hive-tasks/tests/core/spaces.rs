//! A store finds documents by id alone and may hold several spaces. Types and settings have the
//! same key in each, so their ids hang on the id key of the space.

use hive_sync::doc::Actor;
use hive_sync::envelope::Space;
use hive_tasks::{
    IdKey, SettingsPatch, TaskError, TaskRekey, TypeDef, load_settings, load_types, save_type,
    settings_id, type_id, update_settings,
};

use crate::settings::weight;
use crate::types::bill;
use crate::{Device, KEY, at, device, key, with_task};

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
