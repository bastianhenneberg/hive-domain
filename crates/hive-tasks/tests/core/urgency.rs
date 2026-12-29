use std::collections::{BTreeMap, BTreeSet};

use hive_sync::envelope::Space;
use hive_tasks::{
    FactorDef, FactorError, Factors, FieldValue, Levels, Now, Priority, Score, SettingsPatch,
    Shape, Signals, Status, Task, TaskPatch, Types, Urgency, Weights, load_settings,
    update_settings,
};
use jiff::tz::TimeZone;

use crate::settings::weight;
use crate::types::{bill, with_bill, with_value};
use crate::{at, change, device, key, task, with_task};

/// 2027-01-15 08:00 UTC is `at(0)`.
pub(crate) fn now(zones: &BTreeMap<String, TimeZone>, s: i64) -> Now<'_> {
    Now::new(at(s), TimeZone::UTC, zones)
}

fn score(task: &Task, levels: &Levels, types: &Types) -> Score {
    let zones = BTreeMap::new();
    let factors = Factors::default();
    let urgency = Urgency {
        factors: &factors,
        levels,
        types,
    };
    urgency.score(task, &Signals::default(), &now(&zones, 10))
}

fn standard() -> Levels {
    Levels::standard(&Factors::default())
}

fn weights(of: &[(&str, i32)]) -> Weights {
    let mut weights = Weights::default();
    for (path, value) in of {
        weights.set(*path, weight(*value)).unwrap();
    }
    weights
}

/// Factor, value, path and level of each part.
fn parts(score: &Score) -> Vec<(&str, f64, &str, &str)> {
    score
        .parts
        .iter()
        .map(|p| {
            (
                p.factor.as_str(),
                p.value,
                p.path.as_str(),
                p.level.as_str(),
            )
        })
        .collect()
}

#[test]
fn the_breakdown_says_what_counted_and_who_set_it() {
    let mut t = task(&with_task(1));
    t.priority = Some(Priority::High);
    t.status = Status::InProgress;
    t.due = Some("2027-01-22".parse().unwrap());
    let levels = standard().with(key("person"), weights(&[("priority/high", 6550)]));
    let score = score(&t, &levels, &Types::standard());
    assert_eq!(
        parts(&score),
        [
            ("priority", 6.6, "priority/high", "person"),
            ("status", 4.0, "status/in_progress", "standard"),
            ("due", 6.0, "due/max", "standard"),
        ]
    );
    // Of the exact values, not of the rounded ones.
    assert_eq!(score.total.to_bits(), 16.6_f64.to_bits());
}

#[test]
fn a_finished_task_is_not_urgent() {
    let mut t = task(&with_task(1));
    t.priority = Some(Priority::Urgent);
    for status in [Status::Done, Status::Cancelled] {
        t.status = status;
        let score = score(&t, &standard(), &Types::standard());
        assert_eq!(score, Score::default());
    }
}

#[test]
fn a_higher_level_wins_and_a_closer_path_before_that() {
    let mut t = task(&with_task(1));
    t.priority = Some(Priority::High);
    let between = |of| standard().with(key("between"), weights(of));
    let person = |levels: Levels, of| levels.with(key("person"), weights(of));
    let types = Types::standard();
    for (levels, total) in [
        (standard(), 6.0),
        (between(&[("priority/high", 7000)]), 7.0),
        (person(between(&[("priority/high", 7000)]), &[]), 7.0),
        (
            person(
                between(&[("priority/high", 7000)]),
                &[("priority/high", 8000)],
            ),
            8.0,
        ),
        // For plain tasks, from a lower level: it is closer.
        (
            person(
                between(&[("type/task/priority/high", 5000)]),
                &[("priority/high", 8000)],
            ),
            5.0,
        ),
        (between(&[("type/mail/priority/high", 5000)]), 6.0),
        (between(&[("priority/high", 0)]), 0.0),
    ] {
        let found = score(&t, &levels, &types).total;
        assert_eq!(found.to_bits(), f64::to_bits(total), "{levels:?}");
    }
}

#[test]
fn a_field_counts_when_filled_and_once_more_for_its_entry() {
    let (mut d, types) = with_bill(1);
    let levels = standard().with(
        key("person"),
        weights(&[
            ("field/x_bill/amount", 1500),
            ("field/x_bill/color", 1000),
            ("value/x_bill/color/blue", 2000),
            ("value/x_bill/color/red", -9000),
        ]),
    );
    let sum = |d: &crate::Device| score(&task(d), &levels, &types).total;
    assert_eq!(sum(&d).to_bits(), 1.5_f64.to_bits());
    let blue = with_value("color", Some(FieldValue::Choice(key("blue"))));
    change(&mut d, &blue, &types, 4);
    assert_eq!(
        parts(&score(&task(&d), &levels, &types)),
        [
            ("field/amount", 1.5, "field/x_bill/amount", "person"),
            ("field/color", 1.0, "field/x_bill/color", "person"),
            ("value/color/blue", 2.0, "value/x_bill/color/blue", "person"),
        ]
    );
    // Not for a task of another type that still carries the data.
    change(&mut d, &crate::types::to_type(None), &types, 5);
    assert_eq!(sum(&d).to_bits(), 0.0_f64.to_bits());
}

#[test]
fn a_stage_weighs_in_place_of_its_status() {
    let (mut d, types) = with_bill(1);
    let sent = TaskPatch {
        stage: Some(Some(key("sent"))),
        ..TaskPatch::default()
    };
    change(&mut d, &sent, &types, 4);
    let t = task(&d);
    assert_eq!(
        parts(&score(&t, &standard(), &types)),
        [("status", -3.0, "status/waiting", "standard")]
    );
    let levels = standard().with(key("person"), weights(&[("stage/x_bill/sent", 500)]));
    assert_eq!(
        parts(&score(&t, &levels, &types)),
        [("status", 0.5, "stage/x_bill/sent", "person")]
    );
}

#[test]
fn a_type_can_name_the_only_factors_that_count() {
    let mut def = bill();
    def.counts.insert(key("next"));
    let types = Types::standard().with([&def]);
    let mut factors = Factors::default();
    let next = FactorDef {
        key: key("next"),
        shape: Shape::Applies(weight(15_000)),
        replaces: None,
    };
    factors.register(next).unwrap();
    let mut t = task(&with_task(1));
    t.type_key = Some(key("x_bill"));
    t.priority = Some(Priority::Urgent);
    let signals = Signals {
        applies: BTreeSet::from([key("next")]),
        ..Signals::default()
    };
    let zones = BTreeMap::new();
    let urgency = Urgency {
        factors: &factors,
        levels: &Levels::standard(&factors),
        types: &types,
    };
    let score = urgency.score(&t, &signals, &now(&zones, 10));
    assert_eq!(parts(&score), [("next", 15.0, "factor/next", "standard")]);
}

#[test]
fn a_registered_factor_has_a_shape_and_can_take_the_place_of_another() {
    let mut factors = Factors::default();
    for def in [
        FactorDef {
            key: key("deadline"),
            shape: Shape::Near {
                max: weight(18_000),
                window_days: 14,
            },
            replaces: Some(key("due")),
        },
        FactorDef {
            key: key("idle"),
            shape: Shape::PerDay {
                per_day: weight(500),
                max: weight(1200),
            },
            replaces: None,
        },
    ] {
        factors.register(def).unwrap();
    }
    let mut t = task(&with_task(1));
    t.due = Some("2027-01-15".parse().unwrap());
    let zones = BTreeMap::new();
    let urgency = Urgency {
        factors: &factors,
        levels: &Levels::standard(&factors),
        types: &Types::standard(),
    };
    let total = |days: &[(&str, i32)]| {
        let signals = Signals {
            days: days.iter().map(|(k, d)| (key(k), *d)).collect(),
            ..Signals::default()
        };
        urgency.score(&t, &signals, &now(&zones, 10)).total
    };
    for (days, expected) in [
        (&[][..], 12.0),
        (&[("deadline", 7)], 9.0),
        // Far away it adds nothing, and the due date still does not count.
        (&[("deadline", 14)], 0.0),
        (&[("deadline", -1), ("idle", 2)], 19.0),
        (&[("deadline", 14), ("idle", 9)], 1.2),
        (&[("deadline", 14), ("idle", -9)], 0.0),
    ] {
        assert_eq!(total(days).to_bits(), f64::to_bits(expected), "{days:?}");
    }
}

#[test]
fn a_factor_that_does_not_fit_is_not_registered() {
    let def = |k: &str, replaces: Option<&str>| FactorDef {
        key: key(k),
        shape: Shape::Applies(weight(1000)),
        replaces: replaces.map(key),
    };
    let mut factors = Factors::default();
    factors.register(def("tags", None)).unwrap();
    for taken in ["tags", "due", "scheduled", "hidden"] {
        assert_eq!(
            factors.register(def(taken, None)),
            Err(FactorError::Taken(key(taken)))
        );
    }
    assert_eq!(
        factors.register(def("next", Some("moon"))),
        Err(FactorError::NothingToReplace(key("moon")))
    );
    let window = FactorDef {
        shape: Shape::Near {
            max: weight(1000),
            window_days: 0,
        },
        ..def("next", None)
    };
    assert_eq!(
        factors.register(window),
        Err(FactorError::Window(key("next")))
    );
    assert_eq!(factors.iter().count(), 1);
}

#[test]
fn a_weight_from_the_settings_document_counts() {
    let mut d = device(1);
    let patch = SettingsPatch {
        weights: BTreeMap::from([("priority/high".to_owned(), Some(weight(9000)))]),
        ..SettingsPatch::default()
    };
    update_settings(&mut d, &Space::Local, &patch, at(1)).unwrap();
    let settings = load_settings(&d, &Space::Local).unwrap();
    let mut t = task(&with_task(1));
    t.priority = Some(Priority::High);
    let levels = standard().with(key("person"), settings.weights);
    let found = score(&t, &levels, &Types::standard()).total;
    assert_eq!(found.to_bits(), 9.0_f64.to_bits());
}
