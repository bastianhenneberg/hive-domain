use std::collections::{BTreeMap, BTreeSet};

use hive_sync::doc::{Actor, Edit, Value};
use hive_sync::envelope::{DocumentId, Space};
use hive_tasks::{
    Hold, NewTask, Refusal, Status, TaskError, TaskPatch, Types, Waits, create_task, delete_task,
    holds, load_task, restore_task, update_task,
};
use proptest::prelude::*;

use crate::{Device, TASK, at, change, device, id, meet, new_task, refused, task, text, with_task};

pub(crate) fn waits_for(n: u8) -> TaskPatch {
    TaskPatch::default().depends_on(id(n), true)
}

fn no_longer(n: u8) -> TaskPatch {
    TaskPatch::default().depends_on(id(n), false)
}

fn add(d: &mut Device, n: u8, on: &[u8]) {
    let new = on
        .iter()
        .fold(new_task(n), |new, on| new.depends_on(id(*on)));
    create_task(d, &new, &Types::standard(), at(2)).unwrap();
}

/// Blocked and blocking of each of these tasks.
pub(crate) fn held<const N: usize>(d: &Device, tasks: [u8; N]) -> [(bool, bool); N] {
    let loaded = tasks.map(|n| load_task(d, id(n)).unwrap());
    let found = holds(&loaded.iter().map(Waits::from).collect::<Vec<_>>());
    tasks.map(|n| {
        let hold = found.get(&id(n)).copied().unwrap_or_default();
        (hold.blocked, hold.blocking)
    })
}

const BLOCKED: (bool, bool) = (true, false);
const BLOCKING: (bool, bool) = (false, true);
const BOTH: (bool, bool) = (true, true);
const FREE: (bool, bool) = (false, false);

#[test]
fn dependencies_come_and_go_one_by_one() {
    let types = Types::standard();
    let mut d = with_task(1);
    add(&mut d, 3, &[]);
    add(&mut d, 4, &[3]);
    let on = |d: &Device| task(d).depends_on;
    assert!(change(
        &mut d,
        &waits_for(3).depends_on(id(4), true),
        &types,
        3
    ));
    assert!(!change(&mut d, &waits_for(4), &types, 4));
    assert_eq!(on(&d), BTreeSet::from([id(3), id(4)]));
    assert!(change(&mut d, &no_longer(3), &types, 5));
    assert!(!change(&mut d, &no_longer(3), &types, 6));
    assert!(!change(&mut d, &no_longer(77), &types, 6), "never was one");
    assert_eq!(on(&d), BTreeSet::from([id(4)]));
    assert_eq!(held(&d, [TASK, 3, 4]), [BLOCKED, BLOCKING, BOTH]);
    // Of another form or written in another way: kept, and it says nothing.
    let odd = [
        (format!("depends/{}", id(5)), text("maybe")),
        (
            format!("depends/{}", id(4).to_string().to_uppercase()),
            Value::Bool(true),
        ),
        ("depends/me".to_owned(), Value::Bool(true)),
    ];
    for (field, value) in &odd {
        crate::raw(&mut d, field, value.clone(), 7);
    }
    assert_eq!(on(&d), BTreeSet::from([id(4)]));
    assert_eq!(task(&d).extra, BTreeMap::from(odd));
}

#[test]
fn a_task_never_waits_for_itself() {
    let types = Types::standard();
    let mut d = with_task(1);
    add(&mut d, 3, &[TASK]);
    add(&mut d, 4, &[3]);
    for on in [TASK, 3, 4] {
        let why = refused(&mut d, &waits_for(on), &types);
        assert_eq!(why, Refusal::WaitsForItself, "on {on}");
    }
    let itself = new_task(5).depends_on(id(5));
    let made = create_task(&mut d, &itself, &types, at(3));
    assert!(matches!(
        made,
        Err(TaskError::Refused(Refusal::WaitsForItself))
    ));
    // Two ways to the same task are no circle.
    add(&mut d, 6, &[]);
    add(&mut d, 7, &[6]);
    let both = waits_for(6).depends_on(id(7), true);
    assert!(change(&mut d, &both, &types, 4));
}

/// It holds up nobody now, but it would the moment someone opens it again or takes it back.
#[test]
fn a_circle_by_way_of_a_finished_or_trashed_task_is_refused_too() {
    let types = Types::standard();
    let status = |status| TaskPatch::default().status(status);
    for end in [Some(Status::Done), Some(Status::Cancelled), None] {
        let mut d = with_task(1);
        add(&mut d, 3, &[TASK]);
        add(&mut d, 4, &[3]);
        if let Some(end) = &end {
            update_task(&mut d, id(3), &status(end.clone()), &types, at(3)).unwrap();
        } else {
            delete_task(&mut d, id(3), "me", at(3)).unwrap();
        }
        assert_eq!(held(&d, [TASK, 3, 4]), [FREE; 3], "{end:?}");
        for on in [3, 4] {
            let why = refused(&mut d, &waits_for(on), &types);
            assert_eq!(why, Refusal::WaitsForItself, "{end:?} on {on}");
        }
        // The way out: the finished one no longer waits.
        if end.is_none() {
            restore_task(&mut d, id(3), at(4)).unwrap();
        }
        update_task(&mut d, id(3), &no_longer(TASK), &types, at(5)).unwrap();
        assert!(change(&mut d, &waits_for(3), &types, 6), "{end:?}");
    }
}

#[test]
fn a_task_waits_in_its_own_space_and_for_one_that_is_missing() {
    let types = Types::standard();
    let elsewhere: Space = "personal:hive.example".parse().unwrap();
    let mut d = with_task(1).with_actor(elsewhere.clone(), Actor([9; 16]));
    let there = NewTask::new(id(6), elsewhere, id(1), "a", "There");
    create_task(&mut d, &there, &types, at(2)).unwrap();
    let why = refused(&mut d, &waits_for(6), &types);
    assert_eq!(why, Refusal::WaitsElsewhere);
    // Not synced yet: taken at its word, and it counts once it is here.
    assert!(change(&mut d, &waits_for(7), &types, 3));
    assert_eq!(held(&d, [TASK]), [FREE]);
    add(&mut d, 7, &[]);
    assert_eq!(held(&d, [TASK, 7]), [BLOCKED, BLOCKING]);
    // What arrived is no task: it holds up nothing and stops nobody.
    assert!(change(&mut d, &waits_for(8), &types, 4));
    d.create(&Space::Local, "contact", 1, id(8), &[], at(5))
        .unwrap();
    assert!(change(&mut d, &no_longer(7), &types, 6));
    add(&mut d, 9, &[TASK]);
    assert_eq!(held(&d, [TASK, 9]), [BLOCKING, BLOCKED]);
}

#[test]
fn only_live_tasks_hold_up_and_are_held_up() {
    let types = Types::standard();
    let mut d = with_task(1);
    add(&mut d, 3, &[TASK]);
    let all = |d: &Device| held(d, [3, TASK]);
    assert_eq!(all(&d), [BLOCKED, BLOCKING]);
    for (n, s) in [(TASK, 10), (3, 20)] {
        for (status, live) in [
            (Status::Done, false),
            (Status::Waiting, true),
            (Status::Cancelled, false),
            (Status::InProgress, true),
        ] {
            let patch = TaskPatch::default().status(status.clone());
            update_task(&mut d, id(n), &patch, &types, at(s)).unwrap();
            let expected = if live { [BLOCKED, BLOCKING] } else { [FREE; 2] };
            assert_eq!(all(&d), expected, "{n} {status:?}");
        }
        delete_task(&mut d, id(n), "me", at(s + 1)).unwrap();
        assert_eq!(all(&d), [FREE; 2], "{n} in the trash");
        restore_task(&mut d, id(n), at(s + 2)).unwrap();
        assert_eq!(all(&d), [BLOCKED, BLOCKING], "{n} is back");
    }
}

/// Neither device could know. Both tasks count as what they are, and either side can end it.
#[test]
fn two_tasks_that_wait_for_each_other_are_both_blocked_and_blocking() {
    let types = Types::standard();
    for (a, b) in [(1, 2), (2, 1)] {
        let (mut x, mut y) = (with_task(a), device(b));
        add(&mut x, 3, &[]);
        for doc in [TASK, 3] {
            let snapshot = x.snapshot(id(doc)).unwrap();
            y.apply_snapshot(&Space::Local, id(doc), &snapshot).unwrap();
        }
        update_task(&mut x, id(TASK), &waits_for(3), &types, at(5)).unwrap();
        update_task(&mut y, id(3), &waits_for(TASK), &types, at(5)).unwrap();
        for doc in [TASK, 3] {
            meet(&mut x, &mut y, id(doc));
        }
        assert_eq!(held(&x, [TASK, 3]), [BOTH; 2]);
        assert_eq!(held(&y, [TASK, 3]), [BOTH; 2]);
        assert!(change(&mut x, &no_longer(3), &types, 6));
        meet(&mut x, &mut y, id(TASK));
        assert_eq!(held(&y, [TASK, 3]), [BLOCKING, BLOCKED]);
    }
}

#[test]
fn a_circle_of_others_stops_no_change() {
    let types = Types::standard();
    let mut d = with_task(1);
    add(&mut d, 3, &[]);
    add(&mut d, 4, &[3]);
    // Another device let 3 wait for 4 at the same time.
    let other = Edit::set(format!("depends/{}", id(4)), Value::Bool(true));
    d.edit(id(3), &[other], at(5)).unwrap();
    assert!(change(&mut d, &waits_for(4), &types, 6));
    let title = TaskPatch::default().title("Renamed");
    let renamed = update_task(&mut d, id(3), &title, &types, at(7)).unwrap();
    assert!(renamed.is_some());
    assert_eq!(held(&d, [TASK, 3, 4]), [BLOCKED, BOTH, BOTH]);
}

proptest! {
    /// The same as asking each pair of tasks, in whatever order they come.
    #[test]
    fn what_holds_up_what_is_what_each_pair_says(
        tasks in prop::collection::vec(
            (any::<bool>(), prop::collection::btree_set(0_u8..14, 0..4)),
            1..12,
        ),
        turn in 0_usize..12,
    ) {
        // Those from 12 on are not here.
        let tasks: Vec<(DocumentId, bool, BTreeSet<DocumentId>)> = (0_u8..)
            .zip(tasks)
            .map(|(n, (live, on))| (id(n), live, on.into_iter().map(id).collect()))
            .collect();
        let mut waits: Vec<Waits<'_>> =
            tasks.iter().map(|(id, live, on)| Waits::new(*id, *live, on)).collect();
        let found = holds(&waits);
        let holds_up = |a: &Waits<'_>, b: &Waits<'_>| {
            a.id != b.id && a.live && b.live && b.on.contains(&a.id)
        };
        for task in &waits {
            let expected = Hold::default()
                .blocked(waits.iter().any(|other| holds_up(other, task)))
                .blocking(waits.iter().any(|other| holds_up(task, other)));
            prop_assert_eq!(found.get(&task.id).copied().unwrap_or_default(), expected);
        }
        let turn = turn % waits.len();
        waits.rotate_left(turn);
        prop_assert_eq!(holds(&waits), found);
    }
}
