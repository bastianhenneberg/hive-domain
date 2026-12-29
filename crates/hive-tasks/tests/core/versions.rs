//! Frozen documents: of each version, and what the released version before made of them. A program
//! that links v0.8.0 read `task-0.9.0.bin`, changed it in every way v0.8.0 can, and wrote the
//! others. One that links v0.9.0 did the same with the documents of 0.10.0.

use std::path::PathBuf;

use hive_sync::envelope::{DocumentId, Space};
use hive_tasks::{
    Due, Priority, SettingsPatch, Status, Task, TaskPatch, Types, load_settings, load_type,
    save_type, settings_id, to_vtodo, type_id, update_settings,
};

use crate::ical::{content, full, import};
use crate::settings::weight;
use crate::types::{bill, euros};
use crate::{Device, KEY, TASK, at, change, device, id, key, mail, task};

fn file(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/schema-1")
        .join(name)
}

fn load(name: &str, doc: DocumentId) -> Device {
    let mut d = device(9);
    d.apply_snapshot(&Space::Local, doc, &std::fs::read(file(name)).unwrap())
        .unwrap()
        .unwrap();
    d
}

/// Run once on purpose, then the program with v0.8.0:
/// `cargo test -p hive-tasks --test core -- --ignored write_fixtures`.
#[test]
#[ignore = "writes the frozen fixtures; run only when adding a new sample"]
fn write_fixtures() {
    let (mut d, _) = full();
    save_type(&mut d, &Space::Local, &KEY, &bill(), at(4)).unwrap();
    let settings = SettingsPatch::default()
        .urgency_enabled(false)
        .weight("priority/high", Some(weight(6500)));
    update_settings(&mut d, &Space::Local, &KEY, &settings, at(5)).unwrap();
    for (name, doc) in [
        ("task-0.9.0.bin", id(TASK)),
        ("type-0.9.0.bin", type_id(&KEY, &key("x_bill"))),
        ("settings-0.9.0.bin", settings_id(&KEY)),
    ] {
        std::fs::write(file(name), d.snapshot(doc).unwrap()).unwrap();
    }
}

/// Every field v0.8.0 does not know.
fn is_complete(t: &Task) {
    let types = Types::standard().with([&bill()]);
    assert_eq!(t.priority, Some(Priority::High));
    assert_eq!((t.parent_id, &t.origin), (Some(id(9)), &Some(mail())));
    assert_eq!(t.type_key, Some(key("x_bill")));
    assert_eq!(t.stages[&key("x_bill")], key("sent"));
    assert_eq!(t.field(&key("amount"), &types), Some(euros(500)));
    let date = |d: &str| Some(d.parse::<Due>().unwrap());
    assert_eq!(t.wait_until, date("2027-02-01"));
    assert_eq!(t.scheduled, date("2027-01-20T09:00:00[Europe/Berlin]"));
    assert_eq!(t.until, date("2027-12-31T23:59:59Z"));
    assert_eq!(t.rrule.as_deref(), Some("FREQ=WEEKLY;BYDAY=MO,TU"));
    assert_eq!((t.extra.len(), t.ical_extra.len(), t.schema), (0, 0, 1));
}

#[test]
fn format_guard_0_9_0() {
    let t = task(&load("task-0.9.0.bin", id(TASK)));
    is_complete(&t);
    assert_eq!((t.status, t.done), (Status::Waiting, false));
    let of_type = type_id(&KEY, &key("x_bill"));
    let doc = load_type(&load("type-0.9.0.bin", of_type), of_type).unwrap();
    assert_eq!((doc.def, doc.extra.len(), doc.schema), (bill(), 0, 1));
    let d = load("settings-0.9.0.bin", settings_id(&KEY));
    let settings = load_settings(&d, &Space::Local, &KEY).unwrap();
    assert!(!settings.urgency_enabled);
    assert_eq!(settings.weights.get("priority/high"), Some(weight(6500)));
}

#[test]
fn v0_8_0_changes_a_task_and_loses_nothing() {
    let mut d = load("task-0.9.0-changed-by-0.8.0.bin", id(TASK));
    let t = task(&d);
    is_complete(&t);
    assert_eq!(
        (t.title.as_str(), t.notes.as_str()),
        ("Changed by 0.8.0", "Notes.")
    );
    assert_eq!(t.due, Some("2027-01-25".parse().unwrap()));
    // It ticked the task off, and that is what counts.
    assert_eq!((&t.status, t.completed_at), (&Status::Done, None));
    let types = Types::standard().with([&bill()]);
    let again = TaskPatch::default().done(false);
    assert!(change(&mut d, &again, &types, 900));
    assert_eq!(task(&d).status, Status::Open);
}

#[test]
fn a_vtodo_through_v0_8_0_is_the_same_task() {
    // It read our text into a new document and wrote a text of its own from that.
    let before = task(&load("task-0.9.0.bin", id(TASK)));
    let made = task(&load("task-0.9.0-imported-by-0.8.0.bin", id(TASK)));
    is_complete(&made);
    assert_eq!(content(made.clone()), content(before.clone()));
    let text = std::fs::read_to_string(file("task-0.9.0-exported-by-0.8.0.ics")).unwrap();
    let mut other = device(3);
    import(&mut other, &text, 60);
    assert_eq!(content(task(&other)), content(before));
    let mut d = load("task-0.9.0-imported-by-0.8.0.bin", id(TASK));
    assert!(!import(&mut d, &text, 61), "it says nothing new");
    let ours = to_vtodo(&made);
    assert_eq!(ours.matches("\r\nPRIORITY:").count(), 1, "{ours}");
}

/// As [`write_fixtures`], with the program that links v0.9.0 after it:
/// `cargo test -p hive-tasks --test core -- --ignored write_the_fixtures_of_0_10_0`.
#[test]
#[ignore = "writes the frozen fixtures; run only when adding a new sample"]
fn write_the_fixtures_of_0_10_0() {
    let (mut d, types) = full();
    let patch = TaskPatch::default()
        .next(true)
        .depends_on(id(8), true)
        .depends_on(id(10), true);
    change(&mut d, &patch, &types, 4);
    let settings = SettingsPatch::default()
        .weight("factor/next", Some(weight(9000)))
        .weight("type/x_bill/factor/blocked", Some(weight(-500)));
    update_settings(&mut d, &Space::Local, &KEY, &settings, at(5)).unwrap();
    for (name, doc) in [
        ("task-0.10.0.bin", id(TASK)),
        ("settings-0.10.0.bin", settings_id(&KEY)),
    ] {
        std::fs::write(file(name), d.snapshot(doc).unwrap()).unwrap();
    }
}

/// Every field v0.9.0 does not know, and those it does.
fn is_complete_0_10_0(t: &Task) {
    is_complete(t);
    assert!(t.next);
    assert_eq!(t.depends_on, [id(8), id(10)].into());
}

/// The weights of the 0.10.0 sample.
fn has_the_new_weights(d: &Device) {
    let weights = load_settings(d, &Space::Local, &KEY).unwrap().weights;
    assert_eq!(weights.get("factor/next"), Some(weight(9000)));
    let of_bills = weights.get("type/x_bill/factor/blocked");
    assert_eq!(of_bills, Some(weight(-500)));
}

#[test]
fn format_guard_0_10_0() {
    let t = task(&load("task-0.10.0.bin", id(TASK)));
    is_complete_0_10_0(&t);
    assert_eq!((t.status, t.done), (Status::Waiting, false));
    has_the_new_weights(&load("settings-0.10.0.bin", settings_id(&KEY)));
}

#[test]
fn v0_9_0_changes_a_task_and_settings_and_loses_nothing() {
    let mut d = load("task-0.10.0-changed-by-0.9.0.bin", id(TASK));
    let t = task(&d);
    is_complete_0_10_0(&t);
    assert_eq!(
        (t.title.as_str(), t.notes.as_str()),
        ("Changed by 0.9.0", "Notes.")
    );
    assert_eq!(t.due, Some("2027-01-25".parse().unwrap()));
    assert_eq!((&t.status, t.is_deleted()), (&Status::Done, false));
    let types = Types::standard().with([&bill()]);
    let back = TaskPatch::default().next(false).depends_on(id(8), false);
    assert!(change(&mut d, &back, &types, 900));
    let t = task(&d);
    assert!(!t.next && t.depends_on == [id(10)].into());
    let settings = load("settings-0.10.0-changed-by-0.9.0.bin", settings_id(&KEY));
    has_the_new_weights(&settings);
    let read = load_settings(&settings, &Space::Local, &KEY).unwrap();
    assert_eq!(read.weights.get("due/max"), Some(weight(7000)));
}

#[test]
fn a_vtodo_through_v0_9_0_is_the_same_task() {
    let before = task(&load("task-0.10.0.bin", id(TASK)));
    let mut d = load("task-0.10.0-imported-by-0.9.0.bin", id(TASK));
    let made = task(&d);
    is_complete_0_10_0(&made);
    assert_eq!(content(made), content(before.clone()));
    let text = std::fs::read_to_string(file("task-0.10.0-exported-by-0.9.0.ics")).unwrap();
    let mut other = device(3);
    import(&mut other, &text, 60);
    assert_eq!(content(task(&other)), content(before));
    assert!(!import(&mut d, &text, 61), "it says nothing new");
}
