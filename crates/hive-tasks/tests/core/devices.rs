//! Two devices that were offline, and what both show after they met. Each case also with the
//! roles swapped: which write wins must not decide whether the result makes sense.

use std::collections::{BTreeMap, BTreeSet};

use hive_sync::doc::Actor;
use hive_sync::envelope::Space;
use hive_tasks::{
    CoreField, FieldDef, FieldKind, FieldName, FieldValue, NewTask, Node, Priority, Problem, Rule,
    SettingsPatch, Status, TaskPatch, TaskRekey, TypeDef, Types, create_task, load_settings,
    load_task, load_types, problems, save_type, settings_id, shown_parents, type_id,
    update_settings, update_task,
};

use crate::settings::weight;
use crate::types::{bill, euros, to_type, with_value};
use crate::{
    Device, KEY, TASK, at, change, device, id, key, mail, meet, new_task, task, with_task,
};

/// Two devices that both know the task.
fn pair(a: u8, b: u8) -> (Device, Device) {
    let first = with_task(a);
    let mut second = device(b);
    let task = first.snapshot(id(TASK)).unwrap();
    second
        .apply_snapshot(&Space::Local, id(TASK), &task)
        .unwrap();
    (first, second)
}

fn status(status: Status) -> TaskPatch {
    TaskPatch::default().status(status)
}

const ROLES: [(u8, u8); 2] = [(1, 2), (2, 1)];

#[test]
fn done_wins_over_in_progress() {
    let types = Types::standard();
    for (a, b) in ROLES {
        let (mut x, mut y) = pair(a, b);
        change(&mut x, &status(Status::Done), &types, 5);
        change(&mut y, &status(Status::InProgress), &types, 6);
        meet(&mut x, &mut y, id(TASK));
        for d in [&x, &y] {
            let t = task(d);
            assert_eq!((t.status, t.completed_at), (Status::Done, Some(at(5))));
        }
    }
}

#[test]
fn two_tasks_under_each_other_stay_visible() {
    let types = Types::standard();
    for (a, b) in ROLES {
        let (mut x, mut y) = pair(a, b);
        create_task(&mut x, &new_task(3), &types, at(2)).unwrap();
        let other = x.snapshot(id(3)).unwrap();
        y.apply_snapshot(&Space::Local, id(3), &other).unwrap();
        let under = |parent| TaskPatch::default().parent_id(Some(id(parent)));
        update_task(&mut x, id(TASK), &under(3), &types, at(5)).unwrap();
        update_task(&mut y, id(3), &under(TASK), &types, at(5)).unwrap();
        for doc in [TASK, 3] {
            meet(&mut x, &mut y, id(doc));
        }
        for d in [&x, &y] {
            let nodes = [3, TASK].map(|n| Node::from(&load_task(d, id(n)).unwrap()));
            assert_eq!(shown_parents(&nodes), BTreeMap::from([(id(3), id(TASK))]));
        }
    }
}

#[test]
fn a_rule_broken_together_is_shown_and_does_not_block() {
    let types = Types::standard();
    for (a, b) in ROLES {
        let (mut x, mut y) = pair(a, b);
        let origin = |origin| TaskPatch::default().origin(origin);
        change(&mut x, &origin(Some(mail())), &types, 3);
        meet(&mut x, &mut y, id(TASK));
        // One makes it a mail task, the other takes the origin away: each is allowed.
        change(&mut x, &to_type(Some("mail")), &types, 5);
        change(&mut y, &origin(None), &types, 6);
        meet(&mut x, &mut y, id(TASK));
        let missing = Problem::Missing(FieldName::Core(CoreField::Origin));
        for d in [&mut x, &mut y] {
            assert_eq!(
                problems(&task(d), &types),
                BTreeSet::from([missing.clone()])
            );
        }
        assert!(change(&mut x, &status(Status::Done), &types, 7));
        assert!(
            change(&mut y, &origin(Some(mail())), &types, 8),
            "and it can be mended"
        );
    }
}

#[test]
fn settings_made_offline_on_both_come_together() {
    for (a, b) in ROLES {
        let (mut x, mut y) = (device(a), device(b));
        let weigh = |path: &str, w| SettingsPatch::default().weight(path, Some(weight(w)));
        let off = weigh("due/max", 9000).urgency_enabled(false);
        update_settings(&mut x, &Space::Local, &KEY, &off, at(1)).unwrap();
        update_settings(&mut y, &Space::Local, &KEY, &weigh("age/max", 500), at(2)).unwrap();
        meet(&mut x, &mut y, settings_id(&KEY));
        for d in [&x, &y] {
            let settings = load_settings(d, &Space::Local, &KEY).unwrap();
            assert!(!settings.urgency_enabled);
            assert_eq!(
                settings.weights.iter().collect::<Vec<_>>(),
                [("age/max", weight(500)), ("due/max", weight(9000))]
            );
        }
    }
}

#[test]
fn the_same_weight_changed_on_both_is_one_of_the_two() {
    let (mut x, mut y) = (device(1), device(2));
    for (d, w) in [(&mut x, 1000), (&mut y, 2000)] {
        let patch = SettingsPatch::default().weight("due/max", Some(weight(w)));
        update_settings(d, &Space::Local, &KEY, &patch, at(1)).unwrap();
    }
    meet(&mut x, &mut y, settings_id(&KEY));
    let [on_x, on_y] = [&x, &y].map(|d| load_settings(d, &Space::Local, &KEY).unwrap().weights);
    assert_eq!(on_x, on_y);
    assert!([weight(1000), weight(2000)].contains(&on_x.get("due/max").unwrap()));
}

#[test]
fn a_type_made_offline_on_both_is_one_type() {
    for (a, b) in ROLES {
        let (mut x, mut y) = (device(a), device(b));
        save_type(&mut x, &Space::Local, &KEY, &bill(), at(1)).unwrap();
        let mut more = bill();
        let paid = FieldDef::new(FieldKind::YesNo, "Paid").rule(Rule::Forbidden);
        more.fields.insert(key("paid"), paid);
        save_type(&mut y, &Space::Local, &KEY, &more, at(2)).unwrap();
        meet(&mut x, &mut y, type_id(&KEY, &key("x_bill")));
        for d in [&x, &y] {
            assert_eq!(
                load_types(d, &Space::Local).unwrap(),
                std::slice::from_ref(&more)
            );
        }
    }
}

#[test]
fn a_field_removed_here_and_filled_there_keeps_the_value() {
    for (a, b) in ROLES {
        let (mut x, mut y) = pair(a, b);
        save_type(&mut x, &Space::Local, &KEY, &bill(), at(1)).unwrap();
        let of_type = type_id(&KEY, &key("x_bill"));
        let def = x.snapshot(of_type).unwrap();
        y.apply_snapshot(&Space::Local, of_type, &def).unwrap();
        let mut gone = bill();
        gone.fields.get_mut(&key("amount")).unwrap().removed = true;
        save_type(&mut x, &Space::Local, &KEY, &gone, at(5)).unwrap();
        let types = Types::standard().with(&[bill()]);
        let filled = with_value("amount", Some(euros(500))).type_key(Some(key("x_bill")));
        change(&mut y, &filled, &types, 6);
        for doc in [of_type, id(TASK)] {
            meet(&mut x, &mut y, doc);
        }
        for d in [&x, &y] {
            let types = Types::standard().with(&load_types(d, &Space::Local).unwrap());
            assert!(types.get(&key("x_bill")).unwrap().fields[&key("amount")].removed);
            assert_eq!(task(d).field(&key("amount"), &types), Some(euros(500)));
            assert_eq!(problems(&task(d), &types), BTreeSet::new());
        }
    }
}

#[test]
fn different_fields_of_one_task_all_arrive() {
    let types = Types::standard().with(&[bill()]);
    for (a, b) in ROLES {
        let (mut x, mut y) = pair(a, b);
        let filled = with_value("amount", Some(euros(500))).type_key(Some(key("x_bill")));
        change(&mut x, &filled, &types, 3);
        meet(&mut x, &mut y, id(TASK));
        change(&mut x, &with_value("amount", Some(euros(700))), &types, 5);
        let other = with_value("color", Some(FieldValue::Choice(key("red"))))
            .priority(Some(Priority::Low))
            .stage(Some(key("sent")));
        change(&mut y, &other, &types, 6);
        meet(&mut x, &mut y, id(TASK));
        for d in [&x, &y] {
            let t = task(d);
            assert_eq!(t.field(&key("amount"), &types), Some(euros(700)));
            assert_eq!(
                t.field(&key("color"), &types),
                Some(FieldValue::Choice(key("red")))
            );
            assert_eq!(
                (&t.priority, t.stage(&types)),
                (&Some(Priority::Low), Some(&key("sent")))
            );
        }
    }
}

/// Setting what is shown already changes nothing to see, but it says which of the two it is.
#[test]
fn choosing_the_shown_value_settles_what_two_devices_disagree_on() {
    let types = Types::standard();
    for (a, b) in ROLES {
        let (mut x, mut y) = pair(a, b);
        let set = |priority, status| TaskPatch::default().priority(Some(priority)).status(status);
        let first = set(Priority::High, Status::InProgress);
        change(&mut x, &first, &types, 5);
        change(&mut y, &set(Priority::Low, Status::Waiting), &types, 6);
        meet(&mut x, &mut y, id(TASK));
        let conflicts = |d: &Device| {
            let view = d.view(id(TASK)).unwrap();
            view.conflicts("priority").len() + view.conflicts("status").len()
        };
        assert!(conflicts(&x) > 0 && conflicts(&y) > 0);
        let shown = task(&x);
        let again = set(shown.priority.clone().unwrap(), shown.status.clone());
        assert!(change(&mut x, &again, &types, 7));
        assert!(!change(&mut x, &again, &types, 8), "settled");
        meet(&mut x, &mut y, id(TASK));
        for d in [&x, &y] {
            assert_eq!(conflicts(d), 0);
            let t = task(d);
            assert_eq!(
                (t.priority, t.status),
                (shown.priority.clone(), shown.status.clone())
            );
        }
    }
}

/// What was made without a server moves into the person's space with the ids it has there too.
#[test]
fn types_and_settings_join_the_space() {
    let personal: Space = "personal:hive.example".parse().unwrap();
    let mut d = with_task(1);
    save_type(&mut d, &Space::Local, &KEY, &bill(), at(2)).unwrap();
    let off = SettingsPatch::default().urgency_enabled(false);
    update_settings(&mut d, &Space::Local, &KEY, &off, at(3)).unwrap();
    let adopted = d
        .adopt_local(&personal, Actor([7; 16]), &[&TaskRekey::new(&KEY)], at(4))
        .unwrap();
    assert_eq!((adopted.documents, adopted.moved.len()), (3, 0));
    assert!(!load_settings(&d, &personal, &KEY).unwrap().urgency_enabled);
    let types: Vec<TypeDef> = load_types(&d, &personal).unwrap();
    assert_eq!(types, [bill()]);
    let new = NewTask::new(id(9), personal, id(1), "b", "There");
    create_task(&mut d, &new, &Types::standard().with(&types), at(5)).unwrap();
}

#[test]
fn tasks_to_wait_for_named_on_both_devices_all_stay() {
    let types = Types::standard();
    for (a, b) in ROLES {
        let (mut x, mut y) = pair(a, b);
        let on = |n, waits| TaskPatch::default().depends_on(id(n), waits);
        change(&mut x, &on(3, true), &types, 3);
        meet(&mut x, &mut y, id(TASK));
        change(&mut x, &on(4, true), &types, 5);
        change(&mut y, &on(5, true).depends_on(id(3), false), &types, 6);
        meet(&mut x, &mut y, id(TASK));
        for d in [&x, &y] {
            assert_eq!(task(d).depends_on, BTreeSet::from([id(4), id(5)]));
        }
    }
}

#[test]
fn put_next_here_and_taken_back_there_is_the_same_on_both() {
    let types = Types::standard();
    let next = |next| TaskPatch::default().next(next);
    for (a, b) in ROLES {
        let (mut x, mut y) = pair(a, b);
        change(&mut x, &next(true), &types, 3);
        meet(&mut x, &mut y, id(TASK));
        change(&mut x, &next(false), &types, 5);
        change(&mut x, &next(true), &types, 6);
        change(&mut y, &next(false), &types, 7);
        meet(&mut x, &mut y, id(TASK));
        let shown = task(&x).next;
        assert_eq!(task(&y).next, shown);
        // Saying it again settles it.
        assert!(change(&mut x, &next(shown), &types, 8));
        assert!(!change(&mut x, &next(shown), &types, 9));
        meet(&mut x, &mut y, id(TASK));
        assert_eq!(task(&y).next, shown);
    }
}
