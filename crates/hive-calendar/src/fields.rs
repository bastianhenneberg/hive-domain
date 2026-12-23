//! Field names in the documents. English, stable, only ever added.

pub(crate) const KIND_EVENT: &str = "event";
pub(crate) const KIND_CALENDAR: &str = "calendar";

// Both kinds.
pub(crate) const CREATED_AT: &str = "created_at";
pub(crate) const UPDATED_AT: &str = hive_record::UPDATED_AT;
pub(crate) const DELETED_AT: &str = "deleted_at";
pub(crate) const DELETED_BY: &str = "deleted_by";

// Calendar.
pub(crate) const NAME: &str = "name";
pub(crate) const COLOR: &str = "color";
pub(crate) const SORT_KEY: &str = "sort_key";

pub(crate) const CALENDAR_FIELDS: &[&str] = &[
    "kind", "schema", NAME, COLOR, SORT_KEY, CREATED_AT, UPDATED_AT, DELETED_AT, DELETED_BY,
];

// Event.
pub(crate) const CALENDAR_ID: &str = "calendar_id";
pub(crate) const TITLE: &str = "title";
pub(crate) const DESCRIPTION: &str = "description";
pub(crate) const LOCATION: &str = "location";
pub(crate) const STATUS: &str = "status";
pub(crate) const START: &str = "start";
pub(crate) const END: &str = "end";
pub(crate) const DURATION: &str = "duration";
pub(crate) const RRULE: &str = "rrule";
pub(crate) const ORGANIZER: &str = "organizer";
pub(crate) const ICAL_EXTRA: &str = "ical_extra";
pub(crate) const VTIMEZONE: &str = "vtimezone";

pub(crate) const EVENT_FIELDS: &[&str] = &[
    "kind",
    "schema",
    CALENDAR_ID,
    TITLE,
    DESCRIPTION,
    LOCATION,
    STATUS,
    START,
    END,
    DURATION,
    RRULE,
    ORGANIZER,
    ICAL_EXTRA,
    VTIMEZONE,
    CREATED_AT,
    UPDATED_AT,
    DELETED_AT,
    DELETED_BY,
];

/// One key per cancelled occurrence: `exdate/<occurrence key>` = `true` (or `null` = reinstated).
pub(crate) const EXDATE: &str = "exdate/";
/// One key per added occurrence: `rdate/<occurrence key>` = `true` / `null`.
pub(crate) const RDATE: &str = "rdate/";
/// One key per attendee: `attendee/<address>` = the `ATTENDEE` content line / `null`.
pub(crate) const ATTENDEE: &str = "attendee/";
/// One key per alarm: `alarm/<key>` = the `VALARM` block / `null`.
pub(crate) const ALARM: &str = "alarm/";
/// One key per changed field of one occurrence: `override/<occurrence key>/<field>`.
pub(crate) const OVERRIDE: &str = "override/";

/// Fields an occurrence can change.
pub(crate) const OV_TITLE: &str = "title";
pub(crate) const OV_DESCRIPTION: &str = "description";
pub(crate) const OV_LOCATION: &str = "location";
pub(crate) const OV_START: &str = "start";
pub(crate) const OV_END: &str = "end";
pub(crate) const OV_STATUS: &str = "status";
pub(crate) const OV_EXTRA: &str = "extra";
pub(crate) const OVERRIDE_FIELDS: &[&str] = &[
    OV_TITLE,
    OV_DESCRIPTION,
    OV_LOCATION,
    OV_START,
    OV_END,
    OV_STATUS,
    OV_EXTRA,
];

pub(crate) fn override_field(key: &str, field: &str) -> String {
    format!("{OVERRIDE}{key}/{field}")
}
