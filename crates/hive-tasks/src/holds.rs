//! Dependencies: which task holds up which.

use std::collections::{BTreeMap, BTreeSet};

use hive_sync::envelope::DocumentId;

use crate::Task;
use crate::setters::setters;

/// What [`holds`] needs to know of one task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Waits<'a> {
    /// The task.
    pub id: DocumentId,
    /// Neither finished nor in the trash.
    pub live: bool,
    /// The tasks it says it waits for.
    pub on: &'a BTreeSet<DocumentId>,
}

impl<'a> Waits<'a> {
    /// A task and what it says it waits for.
    #[must_use]
    pub fn new(id: DocumentId, live: bool, on: &'a BTreeSet<DocumentId>) -> Self {
        Self { id, live, on }
    }
}

impl<'a> From<&'a Task> for Waits<'a> {
    fn from(task: &'a Task) -> Self {
        Self {
            id: task.id,
            live: !task.status.is_terminal() && !task.is_deleted(),
            on: &task.depends_on,
        }
    }
}

/// How a task stands to those it depends on and those that depend on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Hold {
    /// Another task holds it up.
    pub blocked: bool,
    /// It holds up another task.
    pub blocking: bool,
}

impl Hold {
    setters!(value blocked: bool, value blocking: bool);
}

/// Which tasks are held up and which hold up others; one that is not in the result does neither.
///
/// `tasks` are all tasks of one space. A dependency counts while both tasks are live: not when
/// one is finished, in the trash or not here (yet). Nothing is written, so it counts again once
/// both are back.
///
/// Only what a task says itself counts, not what follows from it by way of others. Two devices
/// can let A wait for B and B for A at the same time: then both are blocked and blocking, the
/// same on every device, until someone takes one of the two back.
#[must_use]
pub fn holds(tasks: &[Waits<'_>]) -> BTreeMap<DocumentId, Hold> {
    let live: BTreeSet<DocumentId> = tasks.iter().filter(|t| t.live).map(|t| t.id).collect();
    let mut holds: BTreeMap<DocumentId, Hold> = BTreeMap::new();
    for task in tasks.iter().filter(|t| t.live) {
        for on in task.on.iter().filter(|on| **on != task.id) {
            if live.contains(on) {
                holds.entry(task.id).or_default().blocked = true;
                holds.entry(*on).or_default().blocking = true;
            }
        }
    }
    holds
}
