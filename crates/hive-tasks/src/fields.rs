//! Field names. English, stable, only ever added (protocol draft, section 2.8).

pub const KIND_TASK: &str = "task";
pub const KIND_LIST: &str = "list";

pub const TITLE: &str = "title";
pub const NOTES: &str = "notes";
pub const LIST_ID: &str = "list_id";
pub const SORT_KEY: &str = "sort_key";
pub const DUE: &str = "due";
/// Where the task came from, as a URI.
pub const ORIGIN: &str = "origin";
pub const DONE: &str = "done";
pub const DELETED_AT: &str = "deleted_at";
pub const DELETED_BY: &str = "deleted_by";
pub const CREATED_AT: &str = "created_at";
pub const UPDATED_AT: &str = hive_record::UPDATED_AT;
pub const NAME: &str = "name";
/// iCalendar properties of an imported VTODO that this version does not map, kept verbatim.
pub const ICAL_EXTRA: &str = "ical_extra";

/// Fields of a task this version knows (everything else is kept in `Task::extra`).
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
    DELETED_AT,
    DELETED_BY,
    CREATED_AT,
    UPDATED_AT,
    ICAL_EXTRA,
];
