//! What can be said of a task at a moment. Computed, never stored: it changes without anyone
//! writing.

use std::collections::BTreeSet;

use crate::setters::setters;
use crate::{Now, Status, Task};

/// Something true of a task now, to filter by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Mark {
    /// Due before now.
    Overdue,
    /// Due today, also if the time is over.
    DueToday,
    /// Due in the current week.
    DueThisWeek,
    /// Hidden from the open list until `wait_until`.
    Hidden,
    /// The day to work on it (`scheduled`) has come.
    Scheduled,
    /// Its date of expiry (`until`) is over. Nothing deletes it.
    Expired,
    /// Being worked on.
    Active,
    /// Held up by another task.
    Blocked,
    /// Has subtasks.
    Parent,
    /// Is a subtask.
    Subtask,
}

/// What only the whole list knows of a task.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Relations {
    /// It is shown under another task ([`shown_parents`](crate::shown_parents)).
    pub is_subtask: bool,
    /// Others are shown under it.
    pub has_subtasks: bool,
    /// Another unfinished task holds it up. Whoever keeps such dependencies says so.
    pub blocked: bool,
}

impl Relations {
    setters!(value is_subtask: bool, value has_subtasks: bool, value blocked: bool);
}

/// Everything true of a task now. A finished task only is a parent or a subtask.
#[must_use]
pub fn marks(task: &Task, relations: Relations, now: &Now<'_>) -> BTreeSet<Mark> {
    let open = !task.status.is_terminal();
    let due = task.due.as_ref().filter(|_| open);
    [
        (Mark::Overdue, due.is_some_and(|d| now.passed(d))),
        (Mark::DueToday, due.is_some_and(|d| now.days_until(d) == 0)),
        (Mark::DueThisWeek, due.is_some_and(|d| now.in_this_week(d))),
        (Mark::Hidden, task.is_hidden(now)),
        (
            Mark::Scheduled,
            open && task.scheduled.as_ref().is_some_and(|s| now.reached(s)),
        ),
        (
            Mark::Expired,
            open && task.until.as_ref().is_some_and(|u| now.passed(u)),
        ),
        (Mark::Active, task.status == Status::InProgress),
        (Mark::Blocked, open && relations.blocked),
        (Mark::Parent, relations.has_subtasks),
        (Mark::Subtask, relations.is_subtask),
    ]
    .into_iter()
    .filter_map(|(mark, holds)| holds.then_some(mark))
    .collect()
}

impl Task {
    /// Whether it is unfinished and out of sight until `wait_until`.
    #[must_use]
    pub fn is_hidden(&self, now: &Now<'_>) -> bool {
        !self.status.is_terminal() && self.wait_until.as_ref().is_some_and(|w| !now.reached(w))
    }

    /// Whether it belongs into the list of what is to do now: unfinished, not in the trash, not
    /// hidden.
    #[must_use]
    pub fn is_listed(&self, now: &Now<'_>) -> bool {
        !self.status.is_terminal() && !self.is_deleted() && !self.is_hidden(now)
    }
}
