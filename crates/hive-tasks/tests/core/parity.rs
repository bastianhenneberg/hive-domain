//! The same number as the engine the weights come from. `fixtures/urgency/*.tsv` hold what that
//! engine gave: total and every part, for each row the case it was asked for.

use std::collections::{BTreeMap, BTreeSet};

use hive_tasks::{
    Due, FactorDef, Factors, Key, Levels, Now, Priority, Shape, Signals, StageDef, Status, Task,
    TypeDef, Types, Urgency, Weights,
};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan};

use crate::settings::weight;
use crate::{key, task, with_task};

const FOUR: &str = include_str!("../fixtures/urgency/four-factors.tsv");
const ALL: &str = include_str!("../fixtures/urgency/all-factors.tsv");

struct Case {
    task: Task,
    signals: Signals,
    total: f64,
    parts: Vec<(String, f64)>,
}

fn noon() -> Timestamp {
    "2026-12-29T12:00:00Z".parse().unwrap()
}

/// Everything the engine knows besides the task, registered as an app would do it.
fn factors() -> Factors {
    let mut factors = Factors::default();
    let deadline = FactorDef {
        key: key("deadline"),
        shape: Shape::Near {
            max: weight(18_000),
            window_days: 14,
        },
        replaces: Some(key("due")),
    };
    factors.register(deadline).unwrap();
    for (name, thousandths) in [
        ("project", 1000),
        ("comments", 1000),
        ("blocking", 8000),
        ("blocked", -5000),
        ("routine", -1000),
        ("next", 15_000),
        ("tags", 1000),
    ] {
        let def = FactorDef {
            key: key(name),
            shape: Shape::Applies(weight(thousandths)),
            replaces: None,
        };
        factors.register(def).unwrap();
    }
    factors
}

/// Its three more stages, and the kind of task for which only one factor counts.
fn types() -> Types {
    let mut work = TypeDef::new(key("x_work"), "Work");
    for (name, status) in [
        ("review", Status::InProgress),
        ("testing", Status::InProgress),
        ("backlog", Status::Open),
    ] {
        let stage = StageDef {
            name: name.into(),
            order: 0,
            status,
            removed: false,
        };
        work.stages.insert(key(name), stage);
    }
    let mut routine = TypeDef::new(key("x_routine"), "Routine");
    routine.counts.insert(key("next"));
    Types::standard().with([&work, &routine])
}

fn stage_weights() -> Weights {
    let mut weights = Weights::default();
    for (stage, thousandths) in [("review", 2000), ("testing", 2000), ("backlog", -3000)] {
        let path = format!("stage/x_work/{stage}");
        weights.set(path, weight(thousandths)).unwrap();
    }
    weights
}

fn cases(file: &str) -> Vec<Case> {
    let plain = task(&with_task(1));
    let types = types();
    file.lines()
        .filter(|l| !l.starts_with('#'))
        .map(|row| case(row, &plain, &types))
        .collect()
}

fn case(row: &str, plain: &Task, types: &Types) -> Case {
    let columns: Vec<&str> = row.split('\t').collect();
    let [
        kind,
        priority,
        status,
        age,
        due,
        deadline,
        applies,
        total,
        parts,
    ] = columns[..]
    else {
        panic!("not a case: {row}");
    };
    let mut task = plain.clone();
    let filled = |s: &&str| *s != "-";
    task.priority = Some(priority).filter(filled).map(Priority::from_key);
    let age = SignedDuration::from_hours(24 * age.parse::<i64>().unwrap());
    task.created_at = Some(noon() - age);
    task.due = Some(due).filter(filled).map(|days| {
        let today = TimeZone::UTC.to_datetime(noon()).date();
        Due::Date(today + days.parse::<i64>().unwrap().days())
    });
    let work = key("x_work");
    let stage = Key::new(status)
        .ok()
        .and_then(|s| Some((s.clone(), types.get(&work)?.stages.get(&s)?.status.clone())));
    if let Some((stage, stands_for)) = stage {
        task.type_key = Some(work.clone());
        task.stages.insert(work, stage);
        task.status = stands_for;
    } else {
        task.status = Status::from_key(status);
        assert!(task.status.is_known(), "{row}");
    }
    let mut signals = Signals::default();
    let applies = Some(applies).filter(filled).into_iter();
    signals.applies = applies.flat_map(|a| a.split(',')).map(key).collect();
    if let Some(days) = Some(deadline).filter(filled) {
        signals.days.insert(key("deadline"), days.parse().unwrap());
    }
    if kind != "plain" {
        signals.applies.insert(key("routine"));
    }
    if kind == "routine" {
        task.type_key = Some(key("x_routine"));
    }
    let parts = Some(parts).filter(filled).into_iter();
    Case {
        task,
        signals,
        total: total.parse().unwrap(),
        parts: parts
            .flat_map(|p| p.split(','))
            .map(|p| p.split_once('=').unwrap())
            .map(|(factor, value)| (factor.to_owned(), value.parse().unwrap()))
            .collect(),
    }
}

/// How many cases come out differently.
fn differences(cases: &[Case], levels: &Levels) -> usize {
    let zones = BTreeMap::new();
    let now = Now::new(noon(), TimeZone::UTC, &zones);
    let (factors, types) = (factors(), types());
    let urgency = Urgency {
        factors: &factors,
        levels,
        types: &types,
    };
    let differs = |case: &&Case| {
        let score = urgency.score(&case.task, &case.signals, &now);
        let parts: Vec<(String, f64)> = score
            .parts
            .into_iter()
            .map(|p| (p.factor, p.value))
            .collect();
        score.total.to_bits() != case.total.to_bits() || parts != case.parts
    };
    cases.iter().filter(differs).count()
}

fn levels() -> Levels {
    Levels::standard(&factors()).with(key("stages"), stage_weights())
}

#[test]
fn the_built_in_factors_give_the_same_number_and_parts() {
    let cases = cases(FOUR);
    assert_eq!(cases.len(), 1890);
    assert_eq!(differences(&cases, &levels()), 0);
}

#[test]
fn with_every_factor_registered_it_is_still_the_same() {
    let cases = cases(ALL);
    assert_eq!(cases.len(), 2400);
    assert_eq!(differences(&cases, &levels()), 0);
}

/// The proof that the comparison compares: one weight a little off, and it shows.
#[test]
fn every_weight_makes_a_difference() {
    let cases = cases(ALL);
    let registered = [
        ("factor/deadline/max", 18_000),
        ("factor/deadline/window_days", 14_000),
        ("factor/project", 1000),
        ("factor/comments", 1000),
        ("factor/blocking", 8000),
        ("factor/blocked", -5000),
        ("factor/routine", -1000),
        ("factor/next", 15_000),
        ("factor/tags", 1000),
    ];
    let known: Vec<(String, i32)> = [Weights::standard(), stage_weights()]
        .iter()
        .flat_map(|w| {
            w.iter()
                .map(|(p, w)| (p.to_owned(), w.thousandths()))
                .collect::<Vec<_>>()
        })
        .chain(registered.map(|(p, w)| (p.to_owned(), w)))
        .collect();
    assert_eq!(known.len(), 24);
    let without_effect: BTreeSet<&str> = known
        .iter()
        .filter(|(path, thousandths)| {
            let off = if path.ends_with("window_days") {
                1000
            } else {
                100
            };
            let mut wrong = Weights::default();
            wrong.set(path.as_str(), weight(thousandths + off)).unwrap();
            differences(&cases, &levels().with(key("wrong"), wrong)) == 0
        })
        .map(|(path, _)| path.as_str())
        .collect();
    // The engine knows no hidden tasks.
    assert_eq!(without_effect, BTreeSet::from(["factor/hidden"]));
}
