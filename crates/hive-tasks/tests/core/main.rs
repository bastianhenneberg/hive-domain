//! Status, types, subtasks, settings and urgency of tasks: on one device, on two that were
//! offline, as iCalendar, and with documents of other versions.

#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

mod dates;
mod depends;
mod devices;
mod ical;
mod next;
mod parity;
mod settings;
mod shapes;
mod spaces;
mod status;
mod tree;
mod types;
mod urgency;
mod versions;

use hive_sync::doc::{Actor, Edit, MemoryStore, Replica, Value};
use hive_sync::envelope::{DocumentId, NoSeal, Space};
use hive_tasks::{
    IdKey, Key, NewTask, Origin, Refusal, Task, TaskError, TaskPatch, Types, create_task,
    load_task, update_task,
};
use jiff::Timestamp;

pub(crate) type Device = Replica<MemoryStore, NoSeal>;

pub(crate) const TASK: u8 = 2;

/// The id key of the space `local`.
pub(crate) const KEY: IdKey = IdKey([7; 32]);

pub(crate) fn at(s: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + s).unwrap()
}

pub(crate) fn id(n: u8) -> DocumentId {
    DocumentId::new(at(0), [n; 10])
}

pub(crate) fn key(k: &str) -> Key {
    Key::new(k).unwrap()
}

pub(crate) fn device(actor: u8) -> Device {
    Replica::new(MemoryStore::new(), NoSeal).with_actor(Space::Local, Actor([actor; 16]))
}

pub(crate) fn new_task(n: u8) -> NewTask {
    NewTask::new(id(n), Space::Local, id(1), "a", "Milk")
}

/// A device with one open plain task.
pub(crate) fn with_task(actor: u8) -> Device {
    let mut d = device(actor);
    create_task(&mut d, &new_task(TASK), &Types::standard(), at(1)).unwrap();
    d
}

pub(crate) fn task(d: &Device) -> Task {
    load_task(d, id(TASK)).unwrap()
}

pub(crate) fn mail() -> Origin {
    Origin::from_uri("mid:a@example.org").unwrap()
}

/// Write to the document as another version would.
pub(crate) fn raw(d: &mut Device, field: &str, value: Value, s: i64) {
    d.edit(id(TASK), &[Edit::set(field, value)], at(s)).unwrap();
}

pub(crate) fn text(s: &str) -> Value {
    Value::Str(s.to_owned())
}

/// Change the task; whether anything was written.
pub(crate) fn change(d: &mut Device, patch: &TaskPatch, types: &Types, s: i64) -> bool {
    update_task(d, id(TASK), patch, types, at(s))
        .unwrap()
        .is_some()
}

pub(crate) fn refused(d: &mut Device, patch: &TaskPatch, types: &Types) -> Refusal {
    let before = task(d);
    let result = update_task(d, id(TASK), patch, types, at(900));
    assert_eq!(task(d), before, "a refused change writes nothing");
    match result {
        Err(TaskError::Refused(why)) => why,
        other => panic!("not refused: {other:?}"),
    }
}

/// Both devices get everything the other has of a document.
pub(crate) fn meet(a: &mut Device, b: &mut Device, doc: DocumentId) {
    let (from_a, from_b) = (a.snapshot(doc).unwrap(), b.snapshot(doc).unwrap());
    a.apply_snapshot(&Space::Local, doc, &from_b).unwrap();
    b.apply_snapshot(&Space::Local, doc, &from_a).unwrap();
}
