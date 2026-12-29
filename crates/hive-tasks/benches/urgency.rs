//! How long it takes to put 10,000 tasks in order of urgency, and before that to find out which
//! of them hold up others.

use std::collections::{BTreeMap, BTreeSet};
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use hive_sync::doc::{Actor, MemoryStore, Replica};
use hive_sync::envelope::{DocumentId, NoSeal, Space};
use hive_tasks::{
    FactorDef, Factors, Key, Levels, NewTask, Now, Priority, Shape, Signals, Status, Task, Types,
    Urgency, Waits, Weight, Weights, create_task, holds, load_task,
};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan};

type AnyError = Box<dyn std::error::Error>;

fn numbered(now: Timestamp, n: i64) -> DocumentId {
    let mut random = [0; 10];
    random[2..].copy_from_slice(&n.to_be_bytes());
    DocumentId::new(now, random)
}

fn tasks(now: Timestamp) -> Result<Vec<Task>, AnyError> {
    let id = DocumentId::new(now, [1; 10]);
    let mut replica =
        Replica::new(MemoryStore::new(), NoSeal).with_actor(Space::Local, Actor([1; 16]));
    let new = NewTask::new(id, Space::Local, id, "a", "Milk");
    create_task(&mut replica, &new, &Types::standard(), now)?;
    let one = load_task(&replica, id)?;
    let today = TimeZone::UTC.to_datetime(now).date();
    let mut tasks = Vec::new();
    for n in 0_i64..10_000 {
        let mut task = one.clone();
        task.id = numbered(now, n);
        let pick = |of: i64| usize::try_from(n % of).unwrap_or_default();
        task.priority = Priority::KNOWN.get(pick(5)).cloned();
        task.status = Status::KNOWN.get(pick(3)).cloned().unwrap_or_default();
        task.created_at = Some(now - SignedDuration::from_hours(24 * (n % 90)));
        task.due = (n % 2 == 0).then(|| hive_tasks::Due::Date(today + (n % 40 - 10).days()));
        task.next = n % 50 == 0;
        if n % 7 == 0 {
            task.depends_on = BTreeSet::from([1, 5].map(|ahead| numbered(now, n + ahead)));
        }
        tasks.push(task);
    }
    Ok(tasks)
}

fn rank(c: &mut Criterion) -> Result<(), AnyError> {
    let at: Timestamp = "2026-12-29T12:00:00Z".parse()?;
    let tasks = tasks(at)?;
    let mut factors = Factors::standard();
    for name in ["project", "comments", "tags"] {
        let weight = Weight::from_thousandths(1000).ok_or("weight")?;
        factors.register(FactorDef::new(Key::new(name)?, Shape::Applies(weight)))?;
    }
    let mut person = Weights::default();
    person.set("due/max", Weight::from_thousandths(9000).ok_or("weight")?)?;
    let levels = Levels::standard(&factors).with(Key::new("person")?, person);
    let types = Types::standard();
    let zones: BTreeMap<String, TimeZone> = BTreeMap::new();
    let now = Now::new(at, TimeZone::UTC, &zones);
    let urgency = Urgency::new(&factors, &levels, &types);
    let signals = |tasks: &[Task]| -> Vec<Signals> {
        let holds = holds(&tasks.iter().map(Waits::from).collect::<Vec<_>>());
        tasks
            .iter()
            .map(|t| Signals::default().held(holds.get(&t.id).copied().unwrap_or_default()))
            .collect()
    };
    c.bench_function("who holds up whom in 10000 tasks", |b| {
        b.iter(|| black_box(signals(&tasks)));
    });
    let signals = signals(&tasks);
    c.bench_function("rank 10000 tasks", |b| {
        b.iter(|| {
            let mut ranked: Vec<(f64, DocumentId)> = tasks
                .iter()
                .zip(&signals)
                .map(|(task, signals)| (urgency.score(task, signals, &now).total, task.id))
                .collect();
            ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
            black_box(ranked)
        });
    });
    Ok(())
}

fn benches(c: &mut Criterion) {
    if let Err(e) = rank(c) {
        // A broken setup must not look like a fast result.
        std::panic::panic_any(e.to_string());
    }
}

criterion_group!(urgency, benches);
criterion_main!(urgency);
