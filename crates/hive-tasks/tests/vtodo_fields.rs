//! Unknown fields of a newer app survive a VTODO round trip with any name, and VTODO texts
//! written in the first tasks form (`X-HIVE-FIELD-FOO-BAR`) still read as before.

#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

use hive_sync::doc::{Actor, Edit, MemoryStore, Replica, Value};
use hive_sync::envelope::{DocumentId, NoSeal, Space};
use hive_tasks::{
    NewList, NewTask, Types, apply_vtodo, create_list, create_task, from_vtodo, load_task, to_vtodo,
};
use jiff::Timestamp;

fn id(n: u8) -> DocumentId {
    DocumentId::new(Timestamp::from_second(1_800_000_000).unwrap(), [n; 10])
}

fn at(s: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + s).unwrap()
}

fn device(actor: u8) -> Replica<MemoryStore, NoSeal> {
    let mut r =
        Replica::new(MemoryStore::new(), NoSeal).with_actor(Space::Local, Actor([actor; 16]));
    create_list(
        &mut r,
        &NewList {
            id: id(1),
            space: Space::Local,
            name: "privat".into(),
            sort_key: "a".into(),
        },
        at(0),
    )
    .unwrap();
    r
}

fn task() -> NewTask {
    NewTask {
        id: id(2),
        space: Space::Local,
        list_id: id(1),
        sort_key: "a".into(),
        title: "Milch".into(),
        notes: String::new(),
        due: None,
        origin: None,
        ..NewTask::new(id(0), Space::Local, id(0), "", "")
    }
}

#[test]
fn unknown_field_with_dash_survives_vtodo_roundtrip() {
    let mut a = device(1);
    create_task(&mut a, &task(), &Types::standard(), at(1)).unwrap();
    // A newer app writes fields whose names the first tasks form could not carry.
    a.edit(
        id(2),
        &[
            Edit::set("foo-bar", Value::Int(1)),
            Edit::set("foo_bar", Value::Int(2)),
            Edit::set("Mood/Today", Value::Str("gut".into())),
        ],
        at(2),
    )
    .unwrap();
    let text = to_vtodo(&load_task(&a, id(2)).unwrap());
    assert!(
        text.contains("X-HIVE-FIELD-FOO-BAR;VALUE=INTEGER:2\r\n"),
        "{text}"
    );
    let mut b = device(2);
    apply_vtodo(&mut b, &from_vtodo(&text).unwrap(), &Space::Local, at(3)).unwrap();
    let got: Vec<(String, Value)> = load_task(&b, id(2)).unwrap().extra.into_iter().collect();
    assert_eq!(
        got,
        [
            ("Mood/Today".to_owned(), Value::Str("gut".into())),
            ("foo-bar".to_owned(), Value::Int(1)),
            ("foo_bar".to_owned(), Value::Int(2)),
        ]
    );
    // Back into the first device: nothing to change.
    assert_eq!(
        apply_vtodo(&mut a, &from_vtodo(&text).unwrap(), &Space::Local, at(4)).unwrap(),
        None
    );
}

#[test]
fn old_vtodo_field_form_still_reads() {
    let mut a = device(1);
    create_task(&mut a, &task(), &Types::standard(), at(1)).unwrap();
    let text = to_vtodo(&load_task(&a, id(2)).unwrap());
    // As the first tasks form wrote `foo_bar` and `priority` (lower-case names also read).
    let old = text.replace(
        "END:VTODO",
        "X-HIVE-FIELD-FOO-BAR;VALUE=INTEGER:7\r\nx-hive-field-priority;VALUE=TEXT:hoch\r\nEND:VTODO",
    );
    let parsed = from_vtodo(&old).unwrap();
    let got: Vec<(&str, &Value)> = parsed.extra.iter().map(|(k, v)| (k.as_str(), v)).collect();
    assert_eq!(
        got,
        [
            ("foo_bar", &Value::Int(7)),
            ("priority", &Value::Str("hoch".into()))
        ]
    );
    apply_vtodo(&mut a, &parsed, &Space::Local, at(2)).unwrap();
    assert_eq!(
        load_task(&a, id(2)).unwrap().extra.get("foo_bar"),
        Some(&Value::Int(7))
    );
}
