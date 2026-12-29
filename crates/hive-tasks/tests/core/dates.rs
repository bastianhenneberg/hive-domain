use std::collections::{BTreeMap, BTreeSet};

use hive_tasks::{
    Due, Factors, Levels, Mark, Now, Refusal, Relations, Signals, Status, Task, TaskPatch, Types,
    Urgency, marks,
};
use jiff::civil::Weekday;
use jiff::tz::{TimeZone, offset};

use crate::{at, change, key, refused, task, with_task};

fn date(s: &str) -> Due {
    s.parse().unwrap()
}

/// Friday 2027-01-15, 09:00 in the zone of the person (one hour east of UTC).
fn friday(zones: &BTreeMap<String, TimeZone>) -> Now<'_> {
    Now::new(at(0), TimeZone::fixed(offset(1)), zones)
}

fn zones() -> BTreeMap<String, TimeZone> {
    BTreeMap::from([("Far/East".to_owned(), TimeZone::fixed(offset(9)))])
}

fn found(t: &Task) -> BTreeSet<Mark> {
    marks(t, Relations::default(), &friday(&zones()))
}

fn with_due(due: &str) -> Task {
    let mut t = task(&with_task(1));
    t.due = Some(date(due));
    t
}

#[test]
fn a_day_is_over_with_its_last_second_and_a_time_at_once() {
    use Mark::{DueThisWeek, DueToday, Overdue};
    for (due, expected) in [
        ("2027-01-14", &[DueThisWeek, Overdue][..]),
        ("2027-01-15", &[DueThisWeek, DueToday]),
        ("2027-01-15T08:59:59", &[DueThisWeek, DueToday, Overdue]),
        ("2027-01-15T09:00:00", &[DueThisWeek, DueToday]),
        ("2027-01-15T07:59:59Z", &[DueThisWeek, DueToday, Overdue]),
        // 16:59 there is 08:59 here; 01:00 tomorrow there is still today here.
        (
            "2027-01-15T16:59:00[Far/East]",
            &[DueThisWeek, DueToday, Overdue],
        ),
        ("2027-01-16T01:00:00[Far/East]", &[DueThisWeek, DueToday]),
        // Nobody knows the zone: the wall clock is all there is.
        (
            "2027-01-15T08:59:00[No/Where]",
            &[DueThisWeek, DueToday, Overdue],
        ),
        ("2027-01-10", &[Overdue]),
        ("2027-01-11", &[DueThisWeek, Overdue]),
        ("2027-01-17", &[DueThisWeek]),
        ("2027-01-18", &[]),
    ] {
        let expected: BTreeSet<Mark> = expected.iter().copied().collect();
        assert_eq!(found(&with_due(due)), expected, "{due}");
    }
}

#[test]
fn a_week_starts_when_the_person_says() {
    let zones = zones();
    let sunday = friday(&zones).weeks_from(Weekday::Sunday);
    for (due, monday_week, sunday_week) in [
        ("2027-01-10", false, true),
        ("2027-01-16", true, true),
        ("2027-01-17", true, false),
    ] {
        assert_eq!(
            friday(&zones).in_this_week(&date(due)),
            monday_week,
            "{due}"
        );
        assert_eq!(sunday.in_this_week(&date(due)), sunday_week, "{due}");
    }
}

#[test]
fn a_task_is_hidden_until_its_day() {
    let types = Types::standard();
    let mut d = with_task(1);
    let hide = |until: &str| TaskPatch {
        wait_until: Some(Some(date(until))),
        ..TaskPatch::default()
    };
    let zones = zones();
    for (until, hidden) in [
        ("2027-01-16", true),
        ("2027-01-15", false),
        ("2027-01-15T09:00:01", true),
        ("2027-01-15T09:00:00", false),
    ] {
        change(&mut d, &hide(until), &types, 2);
        let t = task(&d);
        assert_eq!(t.is_hidden(&friday(&zones)), hidden, "{until}");
        assert_eq!(t.is_listed(&friday(&zones)), !hidden);
        assert_eq!(found(&t).contains(&Mark::Hidden), hidden);
    }
}

#[test]
fn hidden_and_waiting_is_one_reason_and_planned_twice_is_one_too() {
    let zones = zones();
    let factors = Factors::default();
    let levels = Levels::standard(&factors);
    let types = Types::standard();
    let urgency = Urgency {
        factors: &factors,
        levels: &levels,
        types: &types,
    };
    let mut t = task(&with_task(1));
    let mut signals = Signals::default();
    let expect = |t: &Task, signals: &Signals, total: f64| {
        let found = urgency.score(t, signals, &friday(&zones));
        assert_eq!(found.total.to_bits(), total.to_bits(), "{found:?}");
    };
    t.wait_until = Some(date("2027-02-01"));
    expect(&t, &signals, -3.0);
    t.status = Status::Waiting;
    expect(&t, &signals, -3.0);
    t.status = Status::InProgress;
    expect(&t, &signals, 1.0);
    t.wait_until = None;
    t.status = Status::Open;
    t.scheduled = Some(date("2027-01-16"));
    expect(&t, &signals, 0.0);
    signals.applies.insert(key("scheduled"));
    expect(&t, &signals, 5.0);
    t.scheduled = Some(date("2027-01-15"));
    expect(&t, &signals, 5.0);
    signals.applies.clear();
    expect(&t, &signals, 5.0);
}

#[test]
fn an_expired_task_is_marked_and_stays() {
    let mut t = task(&with_task(1));
    t.until = Some(date("2027-01-15"));
    assert!(!found(&t).contains(&Mark::Expired));
    t.until = Some(date("2027-01-14"));
    assert!(found(&t).contains(&Mark::Expired));
    assert!(t.is_listed(&friday(&zones())), "nothing takes it away");
}

#[test]
fn the_other_marks() {
    let mut t = task(&with_task(1));
    t.status = Status::InProgress;
    t.scheduled = Some(date("2027-01-01"));
    let relations = Relations {
        is_subtask: true,
        has_subtasks: true,
        blocked: true,
    };
    let zones = zones();
    assert_eq!(
        marks(&t, relations, &friday(&zones)),
        BTreeSet::from([
            Mark::Scheduled,
            Mark::Active,
            Mark::Blocked,
            Mark::Parent,
            Mark::Subtask
        ])
    );
}

#[test]
fn a_finished_task_is_neither_overdue_nor_hidden() {
    let mut t = with_due("2027-01-01");
    t.status = Status::Cancelled;
    t.wait_until = Some(date("2028-01-01"));
    t.scheduled = Some(date("2027-01-01"));
    t.until = Some(date("2027-01-01"));
    let all = Relations {
        blocked: true,
        ..Relations::default()
    };
    let zones = zones();
    assert_eq!(marks(&t, all, &friday(&zones)), BTreeSet::new());
    assert!(!t.is_listed(&friday(&zones)));
}

#[test]
fn age_is_whole_days_and_never_below_zero() {
    let zones = zones();
    let now = friday(&zones);
    for (seconds, days) in [
        (0, 0),
        (-86_399, 0),
        (-86_400, 1),
        (-864_001, 10),
        (99_999, 0),
    ] {
        assert_eq!(now.days_since(at(seconds)), days);
    }
}

#[test]
fn a_date_is_set_and_taken_away() {
    let types = Types::standard();
    let mut d = with_task(1);
    let all = |value: Option<Due>| TaskPatch {
        wait_until: Some(value.clone()),
        scheduled: Some(value.clone()),
        until: Some(value),
        ..TaskPatch::default()
    };
    let day = date("2027-01-20T09:00:00[Europe/Berlin]");
    assert!(change(&mut d, &all(Some(day.clone())), &types, 2));
    let t = task(&d);
    assert_eq!(
        [t.wait_until, t.scheduled, t.until],
        [const { None::<Due> }; 3].map(|_| Some(day.clone()))
    );
    assert!(change(&mut d, &all(None), &types, 3));
    let t = task(&d);
    assert_eq!((t.wait_until, t.scheduled, t.until), (None, None, None));
    let bad = Due::Zoned {
        local: "2027-01-20T09:00:00".parse().unwrap(),
        tzid: String::new(),
    };
    let result = hive_tasks::update_task(&mut d, t.id, &all(Some(bad)), &types, at(4));
    assert!(matches!(result, Err(hive_tasks::TaskError::InvalidDue(_))));
}

#[test]
fn a_recurrence_rule_is_kept_as_written() {
    let types = Types::standard();
    let mut d = with_task(1);
    let rule = |text: &str| TaskPatch {
        rrule: Some(Some(text.into())),
        ..TaskPatch::default()
    };
    let weekly = "FREQ=WEEKLY;BYDAY=MO,TU;UNTIL=20271231T000000Z";
    assert!(change(&mut d, &rule(weekly), &types, 2));
    assert_eq!(task(&d).rrule.as_deref(), Some(weekly));
    for bad in [
        "",
        "weekly",
        "BYDAY=MO",
        "FREQ=",
        "FREQ=DAILY;",
        "FREQ=DAILY\nX:1",
    ] {
        assert_eq!(refused(&mut d, &rule(bad), &types), Refusal::Rule, "{bad}");
    }
}
