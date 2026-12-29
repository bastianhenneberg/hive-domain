//! Field names. English, stable, only ever added (protocol draft, section 2.8).

pub const KIND_TASK: &str = "task";
pub const KIND_LIST: &str = "list";
/// A task type a person made, or their additions to a built-in one.
pub const KIND_TYPE: &str = "task_type";
/// The settings of a level.
pub const KIND_SETTINGS: &str = "task_settings";

pub const TITLE: &str = "title";
pub const NOTES: &str = "notes";
pub const LIST_ID: &str = "list_id";
pub const SORT_KEY: &str = "sort_key";
pub const DUE: &str = "due";
/// Where the task came from, as a URI.
pub const ORIGIN: &str = "origin";
pub const DONE: &str = "done";
/// Where the task stands. `done` goes with it: older versions know only that one.
pub const STATUS: &str = "status";
pub const PRIORITY: &str = "priority";
pub const COMPLETED_AT: &str = "completed_at";
/// The task it is a subtask of.
pub const PARENT_ID: &str = "parent_id";
/// The key of the task's type; missing for a plain task.
pub const TYPE: &str = "type";
pub const WAIT_UNTIL: &str = "wait_until";
pub const SCHEDULED: &str = "scheduled";
pub const UNTIL: &str = "until";
pub const RRULE: &str = "rrule";
/// `data/<type>/<field>`: the fields of a type.
pub const DATA_PREFIX: &str = "data/";
/// `tag/<name>`, one field per tag, so two devices that tag at the same time lose nothing. This
/// version knows only [`NEXT`]; any other one is kept in `Task::extra`.
pub const NEXT: &str = "tag/next";
/// `depends/<task id>`: a task it waits for, one field each for the same reason.
pub const DEPENDS_PREFIX: &str = "depends/";
/// `stage/<type>`: the stage among those of a type.
pub const STAGE_PREFIX: &str = "stage/";
pub const DELETED_AT: &str = "deleted_at";
pub const DELETED_BY: &str = "deleted_by";
pub const CREATED_AT: &str = "created_at";
pub const UPDATED_AT: &str = hive_record::UPDATED_AT;
pub const NAME: &str = "name";
/// iCalendar properties of an imported VTODO that this version does not map, kept verbatim.
pub const ICAL_EXTRA: &str = "ical_extra";

/// Fields of a task this version knows, besides [`NEXT`] and those that start with
/// [`DATA_PREFIX`], [`STAGE_PREFIX`] or [`DEPENDS_PREFIX`] (everything else is kept in
/// `Task::extra`).
pub const TASK_FIELDS: &[&str] = &[
    hive_sync::doc::KIND_FIELD,
    hive_sync::doc::SCHEMA_FIELD,
    TITLE,
    NOTES,
    LIST_ID,
    SORT_KEY,
    DUE,
    ORIGIN,
    DONE,
    STATUS,
    PRIORITY,
    COMPLETED_AT,
    PARENT_ID,
    TYPE,
    WAIT_UNTIL,
    SCHEDULED,
    UNTIL,
    RRULE,
    DELETED_AT,
    DELETED_BY,
    CREATED_AT,
    UPDATED_AT,
    ICAL_EXTRA,
];
