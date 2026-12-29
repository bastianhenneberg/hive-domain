//! A zoned due date whose zone name the text form cannot carry would be stored and then be
//! unreadable; it is refused when writing.

#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

use hive_sync::doc::{Actor, MemoryStore, Replica};
use hive_sync::envelope::{DocumentId, NoSeal, Space};
use hive_tasks::{
    Due, NewList, NewTask, TaskError, TaskPatch, Types, create_list, create_task, update_task,
};
use jiff::{Timestamp, civil::date};

fn id(n: u8) -> DocumentId {
    DocumentId::new(Timestamp::from_second(1_800_000_000).unwrap(), [n; 10])
}

#[test]
fn zoned_due_with_invalid_tzid_is_rejected() {
    let space = Space::Local;
    let at = Timestamp::from_second(1_800_000_000).unwrap();
    let mut r = Replica::new(MemoryStore::new(), NoSeal).with_actor(space.clone(), Actor([1; 16]));
    create_list(
        &mut r,
        &NewList {
            id: id(1),
            space: space.clone(),
            name: "privat".into(),
            sort_key: "a".into(),
        },
        at,
    )
    .unwrap();
    let bad = Due::Zoned {
        local: date(2026, 12, 24).at(9, 0, 0, 0),
        tzid: String::new(),
    };
    let mut task = NewTask {
        id: id(2),
        space,
        list_id: id(1),
        sort_key: "a".into(),
        title: "t".into(),
        notes: String::new(),
        due: Some(bad.clone()),
        origin: None,
        ..NewTask::new(id(0), Space::Local, id(0), "", "")
    };
    assert!(matches!(
        create_task(&mut r, &task, &Types::standard(), at),
        Err(TaskError::InvalidDue(_))
    ));
    task.due = None;
    create_task(&mut r, &task, &Types::standard(), at).unwrap();
    let patch = TaskPatch {
        due: Some(Some(bad)),
        ..TaskPatch::default()
    };
    assert!(matches!(
        update_task(&mut r, id(2), &patch, &Types::standard(), at),
        Err(TaskError::InvalidDue(_))
    ));
    let good = TaskPatch {
        due: Some(Some(Due::Zoned {
            local: date(2026, 12, 24).at(9, 0, 0, 0),
            tzid: "Europe/Berlin".into(),
        })),
        ..TaskPatch::default()
    };
    assert!(
        update_task(&mut r, id(2), &good, &Types::standard(), at)
            .unwrap()
            .is_some()
    );
}
