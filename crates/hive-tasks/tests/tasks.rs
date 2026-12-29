//! hive-tasks: the five conflict cases of the protocol draft (section 4) with two offline
//! devices synced over a blind relay, conflict hints, schema rules, VTODO and format guard.

#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

use std::path::PathBuf;

use hive_sync::doc::{Actor, DocChange, Edit, MemoryStore, Replica, Value};
use hive_sync::envelope::{
    BundleId, BundleLimits, DeviceId, DocumentId, MemoryRelay, Relay, Remote, Seal, SealError,
    Space,
};
use hive_tasks::{
    Due, HintField, ListPatch, NewList, NewTask, TaskError, TaskPatch, Types, apply_vtodo,
    conflict_hints, create_list, create_task, delete_list, delete_task, from_vtodo, load_list,
    load_task, move_task, restore_list, restore_task, to_vtodo, update_list, update_task,
};
use jiff::{Timestamp, civil::date};

type Device = Replica<MemoryStore, XorSeal>;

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

fn at(s: i64) -> Timestamp {
    Timestamp::from_second(1_766_000_000 + s).unwrap()
}

fn space() -> Space {
    Space::Personal(Remote::primary("hive.example".parse().unwrap()))
}

fn id(n: u8) -> DocumentId {
    DocumentId::new(at(i64::from(n)), [n; 10])
}

fn device(actor: u8) -> Device {
    Replica::new(MemoryStore::new(), XorSeal).with_actor(space(), Actor([actor; 16]))
}

const TASK: u8 = 1;
const PRIVATE: u8 = 2;
const WORK: u8 = 3;

struct Pair {
    desk: Device,
    phone: Device,
    relay: MemoryRelay,
    round: u8,
}

impl Pair {
    /// Task "Steuer" in list "privat" with notes "Belege sammeln.", known to both devices.
    fn new() -> Self {
        let mut desk = device(0xaa);
        for (n, name) in [(PRIVATE, "privat"), (WORK, "arbeit")] {
            let list = NewList {
                id: id(n),
                space: space(),
                name: name.into(),
                sort_key: name.into(),
            };
            create_list(&mut desk, &list, at(1)).unwrap();
        }
        let task = NewTask {
            id: id(TASK),
            space: space(),
            list_id: id(PRIVATE),
            sort_key: "a0".into(),
            title: "Steuer".into(),
            notes: "Belege sammeln.".into(),
            due: None,
            origin: None,
            ..NewTask::new(id(0), Space::Local, id(0), "", "")
        };
        create_task(&mut desk, &task, &Types::standard(), at(2)).unwrap();
        let mut pair = Self {
            desk,
            phone: device(0xbb),
            relay: MemoryRelay::new(),
            round: 0,
        };
        pair.sync();
        pair
    }

    fn push(&mut self, desk: bool) {
        let (d, name) = if desk {
            (&mut self.desk, "desk")
        } else {
            (&mut self.phone, "phone")
        };
        self.round += 1;
        while let Some(b) = d
            .next_bundle(
                &space(),
                &BundleLimits::default(),
                BundleId::new(at(900), [self.round; 10]),
            )
            .unwrap()
        {
            let receipt =
                Relay::accept(&mut self.relay, &DeviceId(name.into()), &b, at(901)).unwrap();
            d.acknowledge(&receipt).unwrap();
        }
    }

    fn pull(&mut self, desk: bool) -> Vec<DocChange> {
        let d = if desk {
            &mut self.desk
        } else {
            &mut self.phone
        };
        let mut out = Vec::new();
        loop {
            let pulled =
                Relay::since(&self.relay, &space(), d.cursor(&space()).unwrap(), 2).unwrap();
            out.extend(d.apply(&pulled, at(902)).unwrap().documents);
            if !pulled.more {
                return out;
            }
        }
    }

    /// Both come online: send, then fetch. Returns what each device saw change.
    fn sync(&mut self) -> (Vec<DocChange>, Vec<DocChange>) {
        self.push(true);
        self.push(false);
        (self.pull(true), self.pull(false))
    }

    /// Both devices show the same task; returns it.
    fn same_task(&self) -> hive_tasks::Task {
        let a = load_task(&self.desk, id(TASK)).unwrap();
        let b = load_task(&self.phone, id(TASK)).unwrap();
        assert_eq!(a, b, "desk and phone must show the same task");
        a
    }
}

fn patch() -> TaskPatch {
    TaskPatch::default()
}

// ---- the five cases (protocol draft, section 4) ------------------------------------------

#[test]
fn case1_same_field() {
    let mut p = Pair::new();
    let desk_title = TaskPatch {
        title: Some("Steuer 2026 (Desktop)".into()),
        ..patch()
    };
    let phone_title = TaskPatch {
        title: Some("Steuererklärung (Handy)".into()),
        ..patch()
    };
    update_task(
        &mut p.desk,
        id(TASK),
        &desk_title,
        &Types::standard(),
        at(10),
    )
    .unwrap();
    update_task(
        &mut p.phone,
        id(TASK),
        &phone_title,
        &Types::standard(),
        at(11),
    )
    .unwrap();
    let (on_desk, on_phone) = p.sync();
    let task = p.same_task();
    assert!(
        on_desk
            .iter()
            .chain(&on_phone)
            .filter(|c| c.id == id(TASK))
            .all(|c| c.conflicted.contains(&"title".to_owned()))
    );
    for device in [&p.desk, &p.phone] {
        let hints = conflict_hints(device, id(TASK)).unwrap();
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].field, HintField::Title);
        assert_eq!(hints[0].current, task.title);
        let mut both = vec![hints[0].current.clone(), hints[0].others[0].clone()];
        both.sort();
        assert_eq!(both, ["Steuer 2026 (Desktop)", "Steuererklärung (Handy)"]);
    }
    // Adopting the other version is an ordinary update; the hint is gone on both devices.
    let other = conflict_hints(&p.desk, id(TASK)).unwrap()[0].others[0].clone();
    update_task(
        &mut p.desk,
        id(TASK),
        &TaskPatch {
            title: Some(other.clone()),
            ..patch()
        },
        &Types::standard(),
        at(12),
    )
    .unwrap();
    p.sync();
    assert_eq!(p.same_task().title, other);
    assert_eq!(conflict_hints(&p.phone, id(TASK)).unwrap(), Vec::new());
}

#[test]
fn case2_delete_vs_edit() {
    let mut p = Pair::new();
    delete_task(&mut p.desk, id(TASK), "bastian@desk", at(10)).unwrap();
    let edit = TaskPatch {
        title: Some("Steuer, dringend".into()),
        notes: Some("Belege sammeln. Handy: Quittung vom Arzt.".into()),
        ..patch()
    };
    update_task(&mut p.phone, id(TASK), &edit, &Types::standard(), at(11)).unwrap();
    p.sync();
    let task = p.same_task();
    assert_eq!(task.deleted_at, Some(at(10)));
    assert_eq!(task.deleted_by.as_deref(), Some("bastian@desk"));
    assert_eq!(task.title, "Steuer, dringend");
    assert_eq!(
        task.notes, "Belege sammeln. Handy: Quittung vom Arzt.",
        "edit survives the delete"
    );
    restore_task(&mut p.phone, id(TASK), at(12)).unwrap();
    p.sync();
    assert!(!p.same_task().is_deleted());
}

#[test]
fn case3_move_vs_rename() {
    let mut p = Pair::new();
    move_task(&mut p.desk, id(TASK), id(WORK), "b0", at(10)).unwrap();
    update_task(
        &mut p.phone,
        id(TASK),
        &TaskPatch {
            title: Some("Steuer umbenannt".into()),
            ..patch()
        },
        &Types::standard(),
        at(11),
    )
    .unwrap();
    p.sync();
    let task = p.same_task();
    assert_eq!(task.list_id, Some(id(WORK)));
    assert_eq!(task.sort_key, "b0");
    assert_eq!(task.title, "Steuer umbenannt");
    assert_eq!(conflict_hints(&p.desk, id(TASK)).unwrap(), Vec::new());
}

#[test]
fn case4_old_app_vs_new_app() {
    let mut p = Pair::new();
    // The phone runs a newer app that knows a field "priority" (written straight to the
    // document, as a newer hive-tasks would).
    p.phone
        .edit(id(TASK), &[Edit::set("priority", Value::Int(1))], at(10))
        .unwrap();
    // The desk runs this (older) version and only changes the title.
    update_task(
        &mut p.desk,
        id(TASK),
        &TaskPatch {
            title: Some("von alter App".into()),
            ..patch()
        },
        &Types::standard(),
        at(11),
    )
    .unwrap();
    p.sync();
    let task = p.same_task();
    assert_eq!(task.title, "von alter App");
    assert_eq!(task.extra.get("priority"), Some(&Value::Int(1)));
    assert!(!task.read_only());
}

#[test]
fn case5_notes_text() {
    let mut p = Pair::new();
    update_task(
        &mut p.desk,
        id(TASK),
        &TaskPatch {
            notes: Some("Belege sammeln. Bis Freitag.".into()),
            ..patch()
        },
        &Types::standard(),
        at(10),
    )
    .unwrap();
    update_task(
        &mut p.phone,
        id(TASK),
        &TaskPatch {
            notes: Some("Handy: Quittungen sammeln.".into()),
            ..patch()
        },
        &Types::standard(),
        at(11),
    )
    .unwrap();
    p.sync();
    let task = p.same_task();
    assert_eq!(task.notes, "Handy: Quittungen sammeln. Bis Freitag.");
    assert_eq!(
        conflict_hints(&p.desk, id(TASK)).unwrap(),
        Vec::new(),
        "text merges silently"
    );
}

#[test]
fn hint_for_due_conflict() {
    let mut p = Pair::new();
    let d1 = Due::Date(date(2026, 12, 24));
    let d2 = Due::Zoned {
        local: date(2026, 12, 27).at(9, 0, 0, 0),
        tzid: "Europe/Berlin".into(),
    };
    update_task(
        &mut p.desk,
        id(TASK),
        &TaskPatch {
            due: Some(Some(d1.clone())),
            ..patch()
        },
        &Types::standard(),
        at(10),
    )
    .unwrap();
    update_task(
        &mut p.phone,
        id(TASK),
        &TaskPatch {
            due: Some(Some(d2.clone())),
            ..patch()
        },
        &Types::standard(),
        at(11),
    )
    .unwrap();
    p.sync();
    let task = p.same_task();
    let hints = conflict_hints(&p.phone, id(TASK)).unwrap();
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0].field, HintField::Due);
    assert_eq!(hints[0].current, task.due.unwrap().to_string());
    let mut both = vec![hints[0].current.clone(), hints[0].others[0].clone()];
    both.sort();
    assert_eq!(both, [d1.to_string(), d2.to_string()]);
}

#[test]
fn no_hint_for_done_conflict() {
    let mut p = Pair::new();
    update_task(
        &mut p.desk,
        id(TASK),
        &TaskPatch {
            done: Some(true),
            ..patch()
        },
        &Types::standard(),
        at(10),
    )
    .unwrap();
    update_task(
        &mut p.phone,
        id(TASK),
        &TaskPatch {
            done: Some(true),
            ..patch()
        },
        &Types::standard(),
        at(11),
    )
    .unwrap();
    update_task(
        &mut p.phone,
        id(TASK),
        &TaskPatch {
            done: Some(false),
            ..patch()
        },
        &Types::standard(),
        at(12),
    )
    .unwrap();
    p.sync();
    p.same_task();
    assert_eq!(
        p.desk.view(id(TASK)).unwrap().conflicts("done").len(),
        1,
        "there is a conflict …"
    );
    assert_eq!(
        conflict_hints(&p.desk, id(TASK)).unwrap(),
        Vec::new(),
        "… but done is silent (F3)"
    );
}

// ---- schema ------------------------------------------------------------------------------

#[test]
fn old_app_keeps_new_field() {
    let mut p = Pair::new();
    let newer = [
        Edit::set("priority", Value::Int(2)),
        Edit::set("flagged", Value::Bool(true)),
        Edit::set("label", Value::Str("Büro".into())),
        Edit::text("comment", "Zeile 1\nZeile 2"),
    ];
    p.desk.edit(id(TASK), &newer, at(10)).unwrap();
    // This version works on the task in every way it can.
    update_task(
        &mut p.desk,
        id(TASK),
        &TaskPatch {
            title: Some("neu".into()),
            done: Some(true),
            ..patch()
        },
        &Types::standard(),
        at(11),
    )
    .unwrap();
    delete_task(&mut p.desk, id(TASK), "desk", at(12)).unwrap();
    restore_task(&mut p.desk, id(TASK), at(13)).unwrap();
    let exported = to_vtodo(&load_task(&p.desk, id(TASK)).unwrap());
    let changed = exported.replace("SUMMARY:neu", "SUMMARY:aus iCal");
    apply_vtodo(
        &mut p.desk,
        &from_vtodo(&changed).unwrap(),
        &space(),
        at(14),
    )
    .unwrap();
    p.sync();
    for device in [&p.desk, &p.phone] {
        let v = device.view(id(TASK)).unwrap();
        assert_eq!(v.value("priority"), Some(Value::Int(2)));
        assert_eq!(v.value("flagged"), Some(Value::Bool(true)));
        assert_eq!(v.value("label"), Some(Value::Str("Büro".into())));
        assert!(v.is_text("comment"), "still a text, not flattened");
        assert_eq!(v.text("comment").as_deref(), Some("Zeile 1\nZeile 2"));
        assert_eq!(v.value("title"), Some(Value::Str("aus iCal".into())));
    }
}

#[test]
fn higher_schema_major_is_read_only() {
    let mut desk = device(1);
    let edits = [
        Edit::set("title", Value::Str("aus der Zukunft".into())),
        Edit::set("list_id", Value::Str(id(PRIVATE).to_string())),
    ];
    desk.create(&space(), "task", 2, id(TASK), &edits, at(1))
        .unwrap();
    let task = load_task(&desk, id(TASK)).unwrap();
    assert!(task.read_only());
    assert_eq!(task.title, "aus der Zukunft");
    let err = update_task(
        &mut desk,
        id(TASK),
        &TaskPatch {
            title: Some("x".into()),
            ..patch()
        },
        &Types::standard(),
        at(2),
    )
    .unwrap_err();
    assert!(
        matches!(err, hive_tasks::TaskError::ReadOnly(_, 2)),
        "{err}"
    );
    assert!(delete_task(&mut desk, id(TASK), "me", at(3)).is_err());
}

#[test]
fn delete_is_tombstone_and_restorable() {
    let mut p = Pair::new();
    let before = p.desk.view(id(TASK)).unwrap().fields();
    delete_task(&mut p.desk, id(TASK), "desk", at(10)).unwrap();
    let after = p.desk.view(id(TASK)).unwrap().fields();
    assert_eq!(before, after, "deleting removes no field");
    let task = load_task(&p.desk, id(TASK)).unwrap();
    assert!(task.is_deleted());
    assert_eq!(task.notes, "Belege sammeln.");
    restore_task(&mut p.desk, id(TASK), at(11)).unwrap();
    let task = load_task(&p.desk, id(TASK)).unwrap();
    assert_eq!((task.deleted_at, task.deleted_by), (None, None));
    assert_eq!(
        restore_task(&mut p.desk, id(TASK), at(12)).unwrap(),
        None,
        "nothing to restore"
    );
}

// ---- VTODO -------------------------------------------------------------------------------

#[test]
fn vtodo_roundtrip_keeps_everything() {
    let mut desk = device(1);
    let long_title = "Steuererklärung 2026 für Bastian – Belege, Quittungen, Spenden und Fahrtkosten zusammentragen";
    let task = NewTask {
        id: id(TASK),
        space: space(),
        list_id: id(PRIVATE),
        sort_key: "a0V".into(),
        title: long_title.into(),
        notes: "Zeile 1\nKomma, Semikolon; Backslash \\ Doppelpunkt: Ende".into(),
        due: Some(Due::Zoned {
            local: date(2026, 12, 24).at(9, 30, 0, 0),
            tzid: "Europe/Berlin".into(),
        }),
        origin: None,
        ..NewTask::new(id(0), Space::Local, id(0), "", "")
    };
    create_task(&mut desk, &task, &Types::standard(), at(1)).unwrap();
    let newer = [
        Edit::set("priority", Value::Int(2)),
        Edit::set("flagged", Value::Bool(false)),
        Edit::set("label", Value::Str("Büro; Steuer, 2026".into())),
        Edit::set("archived", Value::Null),
    ];
    desk.edit(id(TASK), &newer, at(2)).unwrap();
    delete_task(&mut desk, id(TASK), "bastian", at(3)).unwrap();
    let original = load_task(&desk, id(TASK)).unwrap();

    // Another calendar app adds its own properties.
    let long_foreign = "X-LONG:".to_owned() + &"äöü-".repeat(30);
    let text0 = to_vtodo(&original).replace(
        "END:VTODO",
        &format!("X-APPLE-SORT-ORDER:12345\r\nPRIORITY:1\r\nCATEGORIES:Steuer,Privat\r\n{long_foreign}\r\nEND:VTODO"),
    );
    let v1 = from_vtodo(&text0).unwrap();
    assert_eq!(v1.foreign.len(), 4);

    let mut other = device(2);
    apply_vtodo(&mut other, &v1, &Space::Local, at(50))
        .unwrap()
        .unwrap();
    let copy = load_task(&other, id(TASK)).unwrap();
    let text2 = to_vtodo(&copy);
    let mut v2 = from_vtodo(&text2).unwrap();
    assert_ne!(v2.heads, v1.heads, "another device, other changes");
    v2.heads.clone_from(&v1.heads);
    assert_eq!(v2, v1, "nothing lost in VTODO -> document -> VTODO");
    assert_eq!(
        (
            &copy.title,
            &copy.notes,
            &copy.due,
            copy.done,
            &copy.deleted_at,
            &copy.deleted_by,
            &copy.list_id,
            &copy.sort_key,
            &copy.extra,
            &copy.created_at,
            &copy.updated_at,
            &copy.space
        ),
        (
            &original.title,
            &original.notes,
            &original.due,
            original.done,
            &original.deleted_at,
            &original.deleted_by,
            &original.list_id,
            &original.sort_key,
            &original.extra,
            &original.created_at,
            &original.updated_at,
            &original.space
        ),
    );
    assert!(text2.contains("X-APPLE-SORT-ORDER:12345\r\n"));
    assert!(text2.contains("X-HIVE-FIELD-PRIORITY;VALUE=INTEGER:2\r\n"));
    assert!(
        text2.split("\r\n").all(|l| l.len() <= 75),
        "lines folded at 75 octets"
    );
    // Importing the same text again changes nothing.
    assert_eq!(
        apply_vtodo(
            &mut other,
            &from_vtodo(&text2).unwrap(),
            &Space::Local,
            at(60)
        )
        .unwrap(),
        None
    );
}

#[test]
fn vtodo_import_changes_only_differing_fields() {
    let mut p = Pair::new();
    let exported = to_vtodo(&load_task(&p.desk, id(TASK)).unwrap());
    // Meanwhile, on the device: newer notes and a due date.
    let newer = TaskPatch {
        notes: Some("neuere Notiz".into()),
        due: Some(Some(Due::Date(date(2026, 12, 31)))),
        ..patch()
    };
    update_task(&mut p.desk, id(TASK), &newer, &Types::standard(), at(10)).unwrap();
    // The old export comes back from a calendar with only the title changed.
    let from_php = exported.replace("SUMMARY:Steuer\r\n", "SUMMARY:Steuer (aus PHP)\r\n");
    assert_ne!(from_php, exported);
    apply_vtodo(
        &mut p.desk,
        &from_vtodo(&from_php).unwrap(),
        &space(),
        at(11),
    )
    .unwrap()
    .unwrap();
    let task = load_task(&p.desk, id(TASK)).unwrap();
    assert_eq!(task.title, "Steuer (aus PHP)");
    assert_eq!(
        task.notes, "neuere Notiz",
        "old text did not overwrite newer notes"
    );
    assert_eq!(task.due, Some(Due::Date(date(2026, 12, 31))));
}

#[test]
fn due_date_and_datetime_with_tzid_roundtrip() {
    let dues = [
        Due::Date(date(2026, 12, 24)),
        Due::Floating(date(2026, 12, 24).at(18, 0, 0, 0)),
        Due::Zoned {
            local: date(2026, 12, 24).at(9, 0, 0, 0),
            tzid: "America/New_York".into(),
        },
        Due::Utc(date(2026, 12, 24).at(23, 59, 59, 0)),
    ];
    let texts = [
        "2026-12-24",
        "2026-12-24T18:00:00",
        "2026-12-24T09:00:00[America/New_York]",
        "2026-12-24T23:59:59Z",
    ];
    let mut desk = device(1);
    for (i, (due, text)) in dues.iter().zip(texts).enumerate() {
        assert_eq!(due.to_string(), text);
        assert_eq!(text.parse::<Due>().unwrap(), *due);
        let n = u8::try_from(10 + i).unwrap();
        let task = NewTask {
            id: id(n),
            space: space(),
            list_id: id(PRIVATE),
            sort_key: "a".into(),
            title: "t".into(),
            notes: String::new(),
            due: Some(due.clone()),
            origin: None,
            ..NewTask::new(id(0), Space::Local, id(0), "", "")
        };
        create_task(&mut desk, &task, &Types::standard(), at(1)).unwrap();
        let ical = to_vtodo(&load_task(&desk, id(n)).unwrap());
        assert_eq!(from_vtodo(&ical).unwrap().due.as_ref(), Some(due), "{ical}");
    }
    let ical = to_vtodo(&load_task(&desk, id(10)).unwrap());
    assert!(ical.contains("DUE;VALUE=DATE:20261224\r\n"));
    let ical = to_vtodo(&load_task(&desk, id(12)).unwrap());
    assert!(ical.contains("DUE;TZID=America/New_York:20261224T090000\r\n"));
    for bad in [
        "2026-13-01",
        "24.12.2026",
        "2026-12-24T09:00:00[]",
        "2026-12-24T25:00:00",
    ] {
        assert!(bad.parse::<Due>().is_err(), "{bad}");
    }
}

#[test]
fn list_is_own_document_and_move_keeps_title() {
    let mut p = Pair::new();
    move_task(&mut p.desk, id(TASK), id(WORK), "c0", at(10)).unwrap();
    p.sync();
    let task = p.same_task();
    assert_eq!(
        (task.list_id, task.title.as_str()),
        (Some(id(WORK)), "Steuer")
    );
    for list in [PRIVATE, WORK] {
        let l = load_list(&p.phone, id(list)).unwrap();
        assert_eq!(l.space, space());
        let fields = p.phone.view(id(list)).unwrap().fields();
        assert!(
            !fields.iter().any(|f| f.contains("task")),
            "a list holds no task ids: {fields:?}"
        );
    }
    assert_eq!(load_list(&p.phone, id(WORK)).unwrap().name, "arbeit");
    assert!(
        load_list(&p.phone, id(TASK)).is_err(),
        "a task is not a list"
    );
}

#[test]
fn a_list_is_renamed_and_reordered() {
    let mut p = Pair::new();
    let rename = ListPatch {
        name: Some("zuhause".into()),
        ..ListPatch::default()
    };
    let reorder = ListPatch {
        sort_key: Some("z9".into()),
        ..ListPatch::default()
    };
    // Two devices, two fields: both stay.
    update_list(&mut p.desk, id(PRIVATE), &rename, at(10)).unwrap();
    update_list(&mut p.phone, id(PRIVATE), &reorder, at(11)).unwrap();
    p.sync();
    for device in [&p.desk, &p.phone] {
        let list = load_list(device, id(PRIVATE)).unwrap();
        assert_eq!(
            (list.name.as_str(), list.sort_key.as_str()),
            ("zuhause", "z9")
        );
    }
    for unchanged in [rename, ListPatch::default()] {
        assert_eq!(
            update_list(&mut p.desk, id(PRIVATE), &unchanged, at(12)).unwrap(),
            None
        );
    }
}

#[test]
fn a_list_comes_out_of_the_trash_and_its_tasks_stay_as_they_are() {
    let mut p = Pair::new();
    let untouched = p.same_task();
    delete_list(&mut p.desk, id(PRIVATE), "desk", at(10)).unwrap();
    p.sync();
    let list = load_list(&p.phone, id(PRIVATE)).unwrap();
    assert_eq!(
        (list.deleted_at, list.deleted_by.as_deref()),
        (Some(at(10)), Some("desk"))
    );
    restore_list(&mut p.phone, id(PRIVATE), at(11))
        .unwrap()
        .unwrap();
    p.sync();
    let list = load_list(&p.desk, id(PRIVATE)).unwrap();
    assert_eq!((list.deleted_at, list.deleted_by), (None, None));
    assert_eq!(p.same_task(), untouched);
    // A task deleted on its own does not come back with its list.
    delete_task(&mut p.desk, id(TASK), "desk", at(12)).unwrap();
    delete_list(&mut p.desk, id(PRIVATE), "desk", at(13)).unwrap();
    restore_list(&mut p.desk, id(PRIVATE), at(14)).unwrap();
    assert!(load_task(&p.desk, id(TASK)).unwrap().is_deleted());
    assert_eq!(
        restore_list(&mut p.desk, id(PRIVATE), at(15)).unwrap(),
        None,
        "not in the trash"
    );
}

#[test]
fn only_a_list_of_this_version_is_changed_as_a_list() {
    let mut p = Pair::new();
    let patch = ListPatch {
        name: Some("x".into()),
        ..ListPatch::default()
    };
    let before = p.same_task();
    for result in [
        update_list(&mut p.desk, id(TASK), &patch, at(10)),
        restore_list(&mut p.desk, id(TASK), at(11)),
    ] {
        assert!(matches!(result, Err(TaskError::WrongKind(_, "list"))));
    }
    assert_eq!(p.same_task(), before);
    let edits = [
        Edit::set("name", Value::Str("aus der Zukunft".into())),
        Edit::set("deleted_at", Value::Int(1)),
    ];
    p.desk
        .create(&space(), "list", 2, id(9), &edits, at(12))
        .unwrap();
    for result in [
        update_list(&mut p.desk, id(9), &patch, at(13)),
        restore_list(&mut p.desk, id(9), at(14)),
    ] {
        assert!(matches!(result, Err(TaskError::ReadOnly(_, 2))));
    }
    let list = load_list(&p.desk, id(9)).unwrap();
    assert_eq!(list.name, "aus der Zukunft");
    assert!(list.deleted_at.is_some());
}

// ---- format guard ------------------------------------------------------------------------

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/schema-1")
}

/// Writes the frozen task and list. Run once on purpose:
/// `cargo test -p hive-tasks --test tasks -- --ignored write_fixtures`.
#[test]
#[ignore = "writes the frozen fixtures; run only when adding a new sample"]
fn write_fixtures() {
    let mut p = Pair::new();
    let edit = TaskPatch {
        notes: Some("Belege sammeln.\nÄ ö ü ß 🐝".into()),
        due: Some(Some(Due::Zoned {
            local: date(2026, 12, 24).at(9, 0, 0, 0),
            tzid: "Europe/Berlin".into(),
        })),
        done: Some(true),
        ..patch()
    };
    update_task(&mut p.desk, id(TASK), &edit, &Types::standard(), at(10)).unwrap();
    update_task(
        &mut p.phone,
        id(TASK),
        &TaskPatch {
            title: Some("Steuer (Handy)".into()),
            ..patch()
        },
        &Types::standard(),
        at(11),
    )
    .unwrap();
    update_task(
        &mut p.desk,
        id(TASK),
        &TaskPatch {
            title: Some("Steuer (Desktop)".into()),
            ..patch()
        },
        &Types::standard(),
        at(12),
    )
    .unwrap();
    delete_task(&mut p.desk, id(TASK), "bastian", at(13)).unwrap();
    p.sync();
    let dir = fixture_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("task.bin"),
        XorSeal
            .open(&space(), &p.desk.snapshot(id(TASK)).unwrap())
            .unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.join("list.bin"),
        XorSeal
            .open(&space(), &p.desk.snapshot(id(WORK)).unwrap())
            .unwrap(),
    )
    .unwrap();
}

fn load_fixture(name: &str, doc: u8) -> Device {
    let bytes = std::fs::read(fixture_dir().join(name)).unwrap();
    let mut reader = device(0xcc);
    reader
        .apply_snapshot(&space(), id(doc), &XorSeal.seal(&space(), &bytes))
        .unwrap()
        .unwrap();
    reader
}

#[test]
fn format_guard_task_fixture() {
    let reader = load_fixture("task.bin", TASK);
    let task = load_task(&reader, id(TASK)).unwrap();
    assert_eq!(task.schema, 1);
    assert_eq!(task.list_id, Some(id(PRIVATE)));
    assert_eq!(task.sort_key, "a0");
    assert_eq!(task.notes, "Belege sammeln.\nÄ ö ü ß 🐝");
    assert_eq!(
        task.due,
        Some(Due::Zoned {
            local: date(2026, 12, 24).at(9, 0, 0, 0),
            tzid: "Europe/Berlin".into()
        })
    );
    assert!(task.done);
    assert_eq!(task.deleted_at, Some(at(13)));
    assert_eq!(task.deleted_by.as_deref(), Some("bastian"));
    assert_eq!(task.created_at, Some(at(2)));
    assert_eq!(task.extra, std::collections::BTreeMap::new());
    let hints = conflict_hints(&reader, id(TASK)).unwrap();
    assert_eq!(hints.len(), 1);
    let mut both = vec![hints[0].current.clone(), hints[0].others[0].clone()];
    both.sort();
    assert_eq!(both, ["Steuer (Desktop)", "Steuer (Handy)"]);
}

#[test]
fn format_guard_list_fixture() {
    let reader = load_fixture("list.bin", WORK);
    let list = load_list(&reader, id(WORK)).unwrap();
    assert_eq!(
        (list.name.as_str(), list.sort_key.as_str(), list.schema),
        ("arbeit", "arbeit", 1)
    );
    assert_eq!((list.deleted_at, list.deleted_by), (None, None));
    assert_eq!(list.space, space());
}

/// Lists and tasks made before there was a server move into the Personal space as they are.
#[test]
fn records_made_without_a_server_join_the_space() {
    let mut d = Replica::new(MemoryStore::new(), XorSeal).with_actor(Space::Local, Actor([1; 16]));
    let list = NewList {
        id: id(1),
        space: Space::Local,
        name: "privat".into(),
        sort_key: "a".into(),
    };
    create_list(&mut d, &list, at(1)).unwrap();
    let task = NewTask {
        id: id(2),
        space: Space::Local,
        list_id: id(1),
        sort_key: "a".into(),
        title: "Milch".into(),
        notes: String::new(),
        due: None,
        origin: None,
        ..NewTask::new(id(0), Space::Local, id(0), "", "")
    };
    create_task(&mut d, &task, &Types::standard(), at(2)).unwrap();
    let adopted = d
        .adopt_local(&space(), Actor([2; 16]), &[&hive_tasks::REKEY], at(3))
        .unwrap();
    assert_eq!((adopted.documents, adopted.moved.len()), (2, 0));
    let task = load_task(&d, id(2)).unwrap();
    assert_eq!((task.space, task.list_id), (space(), Some(id(1))));
}
