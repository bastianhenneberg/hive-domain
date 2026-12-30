use std::collections::BTreeMap;

use hive_sync::doc::Value;
use hive_tasks::{
    FactorDef, Factors, Levels, Shape, Signals, TaskPatch, Types, Urgency, create_task,
};

use crate::settings::weight;
use crate::urgency::now;
use crate::{at, change, device, key, new_task, raw, task, text, with_task};

fn next(next: bool) -> TaskPatch {
    TaskPatch::default().next(next)
}

#[test]
fn a_task_is_put_next_and_other_tags_are_left_alone() {
    let types = Types::standard();
    let mut d = with_task(1);
    raw(&mut d, "tag/home", Value::Bool(true), 2);
    assert!(!task(&d).next);
    assert!(!change(&mut d, &next(false), &types, 3), "it is not");
    for (on, stored, s) in [(true, Value::Bool(true), 4), (false, Value::Null, 6)] {
        assert!(change(&mut d, &next(on), &types, s));
        assert!(!change(&mut d, &next(on), &types, s + 1));
        assert_eq!(task(&d).next, on);
        let view = d.view(crate::id(crate::TASK)).unwrap();
        assert_eq!(view.value("tag/next"), Some(stored));
        let others = BTreeMap::from([("tag/home".to_owned(), Value::Bool(true))]);
        assert_eq!(task(&d).extra, others);
    }
    // Of another form: kept, and it says nothing.
    raw(&mut d, "tag/next", text("soon"), 8);
    let t = task(&d);
    assert!(!t.next);
    assert_eq!(t.extra.get("tag/next"), Some(&text("soon")));
    assert!(change(&mut d, &next(true), &types, 9));
    assert!(task(&d).next);
}

#[test]
fn next_counts_once_whoever_says_it() {
    let zones = BTreeMap::new();
    let (factors, types) = (Factors::standard(), Types::standard());
    let levels = Levels::standard(&factors);
    let urgency = Urgency::new(&factors, &levels, &types);
    let mut t = task(&with_task(1));
    let said = Signals::default().applying(key("next"));
    for (by_task, signals, total) in [
        (false, &Signals::default(), 0.0),
        (true, &Signals::default(), 15.0),
        (false, &said, 15.0),
        (true, &said, 15.0),
    ] {
        t.next = by_task;
        let found = urgency.score(&t, signals, &now(&zones, 10)).total;
        assert_eq!(
            found.to_bits(),
            f64::to_bits(total),
            "{by_task} {signals:?}"
        );
    }
}

/// Whoever counts days under that name says them itself. Until then the due date counts.
#[test]
fn next_says_nothing_to_a_factor_of_that_name_that_counts_days() {
    let zones = BTreeMap::new();
    let types = Types::standard();
    let mut d = device(1);
    let new = new_task(crate::TASK).due("2027-01-15".parse().unwrap());
    create_task(&mut d, &new, &types, at(1)).unwrap();
    let max = weight(1000);
    for shape in [
        Shape::Near {
            max,
            window_days: 10,
        },
        Shape::PerDay { per_day: max, max },
    ] {
        let mut factors = Factors::default();
        let own = FactorDef::new(key("next"), shape).replaces(key("due"));
        factors.register(own).unwrap();
        let levels = Levels::standard(&factors);
        let urgency = Urgency::new(&factors, &levels, &types);
        let mut t = task(&d);
        let score = |t: &_, signals| urgency.score(t, &signals, &now(&zones, 10));
        let before = score(&t, Signals::default());
        assert!(before.parts.iter().any(|p| p.factor == "due"));
        t.next = true;
        assert_eq!(score(&t, Signals::default()), before);
        let said = score(&t, Signals::default().with_days(key("next"), 5));
        let factors: Vec<_> = said.parts.iter().map(|p| p.factor.as_str()).collect();
        assert!(
            factors.contains(&"next") && !factors.contains(&"due"),
            "{factors:?}"
        );
    }
}
