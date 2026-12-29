use hive_sync::doc::Value;
use hive_tasks::{Priority, Refusal, Status, TaskPatch, Types, create_task};

use crate::{at, change, device, new_task, raw, refused, task, text, with_task};

fn to(status: Status) -> TaskPatch {
    TaskPatch::default().status(status)
}

fn ticked(done: bool) -> TaskPatch {
    TaskPatch::default().done(done)
}

#[test]
fn done_decides_and_status_says_the_rest() {
    let someday = || Status::Unknown("someday".into());
    for (done, stored, read) in [
        (false, None, Status::Open),
        (false, Some("open"), Status::Open),
        (false, Some("in_progress"), Status::InProgress),
        (false, Some("waiting"), Status::Waiting),
        (false, Some("done"), Status::Open),
        (false, Some("cancelled"), Status::Open),
        (false, Some("someday"), someday()),
        (true, None, Status::Done),
        (true, Some("open"), Status::Done),
        (true, Some("in_progress"), Status::Done),
        (true, Some("waiting"), Status::Done),
        (true, Some("done"), Status::Done),
        (true, Some("cancelled"), Status::Cancelled),
        (true, Some("someday"), Status::Done),
    ] {
        let mut d = with_task(1);
        raw(&mut d, "done", Value::Bool(done), 2);
        if let Some(stored) = stored {
            raw(&mut d, "status", text(stored), 3);
        }
        assert_eq!(task(&d).status, read, "done {done}, status {stored:?}");
    }
}

#[test]
fn every_status_is_written_so_that_an_old_app_sees_what_is_finished() {
    let mut d = with_task(1);
    let states = Status::KNOWN.into_iter().skip(1).chain([Status::Open]);
    for (status, s) in states.zip(10..) {
        assert!(change(&mut d, &to(status.clone()), &Types::standard(), s));
        let t = task(&d);
        assert_eq!((t.done, &t.status), (status.is_terminal(), &status));
        assert_eq!(t.completed_at, (status == Status::Done).then(|| at(s)));
        assert!(!change(&mut d, &to(status), &Types::standard(), s + 100));
    }
}

#[test]
fn ticking_off_and_opening_again() {
    let types = Types::standard();
    let mut d = with_task(1);
    assert!(change(&mut d, &to(Status::InProgress), &types, 2));
    assert!(!change(&mut d, &ticked(false), &types, 3), "it is not done");
    assert_eq!(task(&d).status, Status::InProgress);
    assert!(change(&mut d, &ticked(true), &types, 4));
    assert!(!change(&mut d, &ticked(true), &types, 5));
    assert_eq!(task(&d).completed_at, Some(at(4)));
    assert!(change(&mut d, &ticked(false), &types, 6));
    let t = task(&d);
    assert_eq!((t.status, t.completed_at), (Status::Open, None));
    // A cancelled task is finished already.
    assert!(change(&mut d, &to(Status::Cancelled), &types, 7));
    assert!(!change(&mut d, &ticked(true), &types, 8));
    assert_eq!(task(&d).status, Status::Cancelled);
}

#[test]
fn an_old_app_opens_a_task_again_and_no_old_date_is_left() {
    let types = Types::standard();
    let mut d = with_task(1);
    change(&mut d, &ticked(true), &types, 2);
    raw(&mut d, "done", Value::Bool(false), 3);
    let t = task(&d);
    assert_eq!((t.status, t.completed_at), (Status::Open, None));
    change(&mut d, &to(Status::Waiting), &types, 4);
    let stored = d.view(crate::id(crate::TASK)).unwrap();
    assert_eq!(stored.value("completed_at"), Some(Value::Null));
}

#[test]
fn done_and_status_together_are_refused() {
    let both = ticked(true).status(Status::Done);
    let why = refused(&mut with_task(1), &both, &Types::standard());
    assert_eq!(why, Refusal::TwoStates);
}

#[test]
fn what_a_newer_app_wrote_is_shown_and_not_written() {
    let types = Types::standard();
    let mut d = with_task(1);
    raw(&mut d, "status", text("someday"), 2);
    raw(&mut d, "priority", text("extreme"), 3);
    let t = task(&d);
    assert_eq!(t.priority, Some(Priority::Unknown("extreme".into())));
    assert!(!t.status.is_terminal(), "stays in the list");
    let status = to(Status::Unknown("later".into()));
    assert_eq!(
        refused(&mut d, &status, &types),
        Refusal::UnknownKey("later".into())
    );
    let priority = TaskPatch::default().priority(Some(Priority::Unknown("worse".into())));
    assert_eq!(
        refused(&mut d, &priority, &types),
        Refusal::UnknownKey("worse".into())
    );
    // Everything else about it can be changed, and the two stay.
    let title = TaskPatch::default().title("Bread");
    assert!(change(&mut d, &title, &types, 4));
    let after = task(&d);
    assert_eq!((after.status, after.priority), (t.status, t.priority));
}

#[test]
fn a_value_of_another_form_is_kept_until_it_is_replaced() {
    let types = Types::standard();
    for (field, wrong) in [
        ("priority", Value::Int(2)),
        ("status", Value::Int(3)),
        ("parent_id", text("no id")),
        ("type", text("No Key")),
        ("scheduled", text("soon")),
        ("completed_at", text("yesterday")),
        ("rrule", text("now and then")),
        ("stage/mail", Value::Bool(true)),
    ] {
        let mut d = with_task(1);
        raw(&mut d, field, wrong.clone(), 2);
        let t = task(&d);
        assert_eq!(t.extra.get(field), Some(&wrong), "{field}");
        assert_eq!(
            (t.status, t.priority, t.type_key),
            (Status::Open, None, None)
        );
    }
    let mut d = with_task(1);
    raw(&mut d, "priority", Value::Int(2), 2);
    let none = TaskPatch::default().priority(None);
    assert!(
        change(&mut d, &none, &types, 3),
        "clearing it says something"
    );
    assert_eq!(task(&d).extra.len(), 0);
}

#[test]
fn a_priority_is_set_changed_and_taken_away() {
    let types = Types::standard();
    let mut d = with_task(1);
    let set = |priority| TaskPatch::default().priority(priority);
    assert!(!change(&mut d, &set(None), &types, 2), "it has none");
    for priority in Priority::KNOWN {
        assert!(change(&mut d, &set(Some(priority.clone())), &types, 3));
        assert_eq!(task(&d).priority, Some(priority));
    }
    assert!(change(&mut d, &set(None), &types, 4));
    assert_eq!((task(&d).priority, task(&d).extra.len()), (None, 0));
}

#[test]
fn a_plain_new_task_writes_nothing_an_old_app_does_not_know() {
    let d = with_task(1);
    let fields = d.view(crate::id(crate::TASK)).unwrap().fields();
    for field in ["status", "priority", "type", "parent_id", "wait_until"] {
        assert!(!fields.contains(&field.to_owned()), "{field}");
    }
    let mut d = device(2);
    let new = new_task(crate::TASK)
        .status(Status::Done)
        .priority(Priority::High);
    create_task(&mut d, &new, &Types::standard(), at(5)).unwrap();
    let t = task(&d);
    assert_eq!((t.done, t.completed_at), (true, Some(at(5))));
    assert_eq!(t.priority, Some(Priority::High));
}

#[test]
fn a_form_that_sends_back_an_unknown_value_as_it_was_is_not_refused() {
    let types = Types::standard();
    let mut d = with_task(1);
    raw(&mut d, "status", text("someday"), 2);
    raw(&mut d, "priority", text("extreme"), 3);
    let t = task(&d);
    let same = TaskPatch::default()
        .status(t.status.clone())
        .priority(t.priority.clone());
    assert!(!change(&mut d, &same, &types, 4));
    assert!(change(&mut d, &same.clone().title("Bread"), &types, 5));
    let after = task(&d);
    assert_eq!((after.title.as_str(), after.status), ("Bread", t.status));
    assert_eq!(after.priority, t.priority);
    let other = same.priority(Some(Priority::Unknown("worse".into())));
    assert_eq!(
        refused(&mut d, &other, &types),
        Refusal::UnknownKey("worse".into())
    );
}
