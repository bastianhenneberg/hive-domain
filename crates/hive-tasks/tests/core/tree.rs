use std::collections::BTreeMap;

use hive_sync::envelope::Space;
use hive_tasks::{
    NewTask, Node, Refusal, TaskPatch, Types, create_task, delete_task, load_task, restore_task,
    shown_parents, update_task,
};
use proptest::prelude::*;

use crate::{Device, TASK, at, change, id, new_task, refused, task, with_task};

fn under(parent: u8) -> TaskPatch {
    TaskPatch {
        parent_id: Some(Some(id(parent))),
        ..TaskPatch::default()
    }
}

fn add(d: &mut Device, n: u8, parent: u8) {
    let new = NewTask {
        parent_id: Some(id(parent)),
        ..new_task(n)
    };
    create_task(d, &new, &Types::standard(), at(2)).unwrap();
}

fn nodes(d: &Device, tasks: &[u8]) -> Vec<Node> {
    tasks
        .iter()
        .map(|n| Node::from(&load_task(d, id(*n)).unwrap()))
        .collect()
}

#[test]
fn a_task_never_comes_under_itself() {
    let mut d = with_task(1);
    add(&mut d, 3, TASK);
    add(&mut d, 4, 3);
    for parent in [TASK, 3, 4] {
        let why = refused(&mut d, &under(parent), &Types::standard());
        assert_eq!(why, Refusal::Circle, "under {parent}");
    }
    // Moving a branch elsewhere is fine.
    let top = NewTask::new(id(5), Space::Local, id(1), "b", "Other");
    create_task(&mut d, &top, &Types::standard(), at(3)).unwrap();
    assert!(change(&mut d, &under(5), &Types::standard(), 4));
}

#[test]
fn a_parent_is_in_the_same_space_and_may_be_missing() {
    let mut d = with_task(1);
    let elsewhere: Space = "personal:hive.example".parse().unwrap();
    let other = NewTask::new(id(6), elsewhere.clone(), id(1), "a", "There");
    let mut d2 = d;
    d2 = d2.with_actor(elsewhere, hive_sync::doc::Actor([9; 16]));
    create_task(&mut d2, &other, &Types::standard(), at(2)).unwrap();
    d = d2;
    let why = refused(&mut d, &under(6), &Types::standard());
    assert_eq!(why, Refusal::OtherSpace);
    // Not synced yet: taken at its word, shown at the top until it is here.
    assert!(change(&mut d, &under(77), &Types::standard(), 3));
    assert_eq!(task(&d).parent_id, Some(id(77)));
    assert_eq!(shown_parents(&nodes(&d, &[TASK])), BTreeMap::new());
}

#[test]
fn subtasks_of_a_trashed_task_come_up_and_go_back() {
    let mut d = with_task(1);
    add(&mut d, 3, TASK);
    add(&mut d, 4, 3);
    let all = [TASK, 3, 4];
    let before = BTreeMap::from([(id(3), id(TASK)), (id(4), id(3))]);
    assert_eq!(shown_parents(&nodes(&d, &all)), before);
    delete_task(&mut d, id(3), "me", at(5)).unwrap();
    assert_eq!(
        shown_parents(&nodes(&d, &all)),
        BTreeMap::from([(id(3), id(TASK))])
    );
    restore_task(&mut d, id(3), at(6)).unwrap();
    assert_eq!(shown_parents(&nodes(&d, &all)), before);
}

#[test]
fn a_circle_of_others_does_not_stop_a_change() {
    let mut d = with_task(1);
    add(&mut d, 3, TASK);
    add(&mut d, 4, 3);
    // Another device put 3 under 4 at the same time.
    let parent = hive_sync::doc::Edit::set("parent_id", crate::text(&id(4).to_string()));
    d.edit(id(3), &[parent], at(5)).unwrap();
    assert!(change(&mut d, &under(4), &Types::standard(), 6));
    let title = TaskPatch {
        title: Some("Renamed".into()),
        ..TaskPatch::default()
    };
    let changed = update_task(&mut d, id(3), &title, &Types::standard(), at(7)).unwrap();
    assert!(changed.is_some());
}

proptest! {
    /// Whatever parents the documents name: nothing is its own ancestor, every task but one of
    /// each circle keeps its parent, and the order of the list does not matter.
    #[test]
    fn what_is_shown_is_always_a_tree(
        parents in prop::collection::vec((prop::option::of(0_u8..12), any::<bool>()), 1..12),
        turn in 0_usize..12,
    ) {
        let mut nodes: Vec<Node> = parents
            .iter()
            .zip(0_u8..)
            .map(|(&(parent, trashed), n)| Node { id: id(n), parent: parent.map(id), trashed })
            .collect();
        let shown = shown_parents(&nodes);
        for node in &nodes {
            let mut above = shown.get(&node.id);
            let mut steps = 0;
            while let Some(parent) = above {
                steps += 1;
                prop_assert!(steps <= nodes.len(), "a circle is shown");
                above = shown.get(parent);
            }
        }
        let turn = turn % nodes.len();
        nodes.rotate_left(turn);
        prop_assert_eq!(shown_parents(&nodes), shown);
    }
}
