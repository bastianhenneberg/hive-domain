//! Calendars and events as sync documents (`hive-sync`): recurrence expansion with time zone
//! rules from the caller, and VEVENT export and import.
//!
//! - Every calendar and every event is its own document; an event points to its calendar with
//!   `calendar_id`.
//! - A **series is one document**. Each cancelled occurrence, added date, attendee, alarm and
//!   each changed field of one occurrence is its own key in it (`exdate/<key>`,
//!   `override/<key>/<field>` …), so two devices changing different occurrences never
//!   overwrite each other, and deleting a series keeps an occurrence edited elsewhere in the
//!   trash with it.
//! - Deleting sets `deleted_at`, it never removes anything. Concurrent edits of title, start or
//!   end give a conflict hint ([`conflict_hints`]); everything else resolves silently (F3).
//!
//! No I/O, no clock, no time zone database: time and zone rules come as arguments.

mod calendar;
mod doc;
mod error;
mod event;
mod expand;
mod fields;
mod ics;
mod key;
mod rule;

pub use calendar::{
    Calendar, CalendarColor, CalendarPatch, NewCalendar, create_calendar, delete_calendar,
    load_calendar, restore_calendar, update_calendar,
};
pub use error::CalendarError;
pub use event::{
    Alarm, Attendee, ConflictHint, Event, EventDuration, EventEnd, EventPatch, EventStatus,
    HintField, NewEvent, OccurrencePatch, Override, Participation, cancel_occurrence,
    conflict_hints, create_event, delete_event, load_event, move_event, reinstate_occurrence,
    remove_attendee, restore_event, set_attendee, update_event, update_occurrence,
};
pub use expand::{
    ExpandProblem, Expansion, Occurrence, OccurrenceSpan, ProblemKind, Window, expand,
};
pub use hive_time::{TimeValue, TimeZones};
pub use ics::{IcsEvent, apply_ics, parse_ics, to_ics};
pub use key::{KeyError, OccurrenceKey};
pub use rule::{DayRule, Frequency, RecurrenceRule, RuleEnd, RuleError};

/// Schema major of calendar and event documents written by this version. A document with a
/// higher major is shown read-only ("please update").
pub const SCHEMA_MAJOR: i64 = 1;

/// This crate's part in [`Replica::adopt_local`](hive_sync::doc::Replica::adopt_local): all ids
/// are random, so nothing changes.
pub const REKEY: hive_sync::doc::KeepIds =
    hive_sync::doc::KeepIds(&[fields::KIND_CALENDAR, fields::KIND_EVENT]);
