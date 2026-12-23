//! Calendars: own documents with name and colour. Events point to them with `calendar_id`.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use hive_sync::doc::{DocStore, Edit, Replica, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal, Space};
use jiff::Timestamp;

use crate::SCHEMA_MAJOR;
use crate::doc::{check_kind, ms, schema_of, str_of, ts, unknown_fields, write};
use crate::error::{CalendarError, text_error};
use crate::fields::{
    CALENDAR_FIELDS, COLOR, CREATED_AT, DELETED_AT, DELETED_BY, KIND_CALENDAR, NAME, SORT_KEY,
    UPDATED_AT,
};
use hive_record::text::check_line;

const NAME_MAX: usize = 200;

/// A calendar colour `#RRGGBB`. (Not named `Color`: that clashes with `SwiftUI` and Compose.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CalendarColor(pub [u8; 3]);

impl fmt::Display for CalendarColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02X}{g:02X}{b:02X}")
    }
}

impl FromStr for CalendarColor {
    type Err = CalendarError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let hex = s.strip_prefix('#').ok_or(CalendarError::InvalidColor)?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(CalendarError::InvalidColor);
        }
        let byte = |i: usize| {
            u8::from_str_radix(hex.get(i..i + 2).unwrap_or_default(), 16)
                .map_err(|_| CalendarError::InvalidColor)
        };
        Ok(Self([byte(0)?, byte(2)?, byte(4)?]))
    }
}

/// A calendar as read from its document.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Calendar {
    /// Id.
    pub id: DocumentId,
    /// Space.
    pub space: Space,
    /// Name.
    pub name: String,
    /// Colour (`None` if missing or unreadable).
    pub color: Option<CalendarColor>,
    /// Position among the calendars.
    pub sort_key: String,
    /// In the trash since.
    pub deleted_at: Option<Timestamp>,
    /// Who moved it to the trash.
    pub deleted_by: Option<String>,
    /// Schema major of the document.
    pub schema: i64,
    /// Created (display only).
    pub created_at: Option<Timestamp>,
    /// Last change (display only).
    pub updated_at: Option<Timestamp>,
    /// Fields this version does not know; never touched.
    pub extra: BTreeMap<String, Value>,
}

impl Calendar {
    /// Written by a newer app: show only.
    #[must_use]
    pub fn read_only(&self) -> bool {
        self.schema > SCHEMA_MAJOR
    }
}

/// A new calendar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewCalendar {
    /// Id.
    pub id: DocumentId,
    /// Space.
    pub space: Space,
    /// Name.
    pub name: String,
    /// Colour.
    pub color: CalendarColor,
    /// Position.
    pub sort_key: String,
}

/// Changes to a calendar; `None` = unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CalendarPatch {
    /// New name.
    pub name: Option<String>,
    /// New colour.
    pub color: Option<CalendarColor>,
    /// New position.
    pub sort_key: Option<String>,
}

fn check_name(name: &str) -> Result<(), CalendarError> {
    check_line(name, NAME_MAX).map_err(|p| text_error("name", p))
}

/// Create a calendar.
///
/// # Errors
/// Invalid name, sync errors (e.g. the id exists).
pub fn create_calendar<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    calendar: &NewCalendar,
    at: Timestamp,
) -> Result<ChangeHash, CalendarError> {
    check_name(&calendar.name)?;
    let edits = [
        Edit::set(NAME, Value::Str(calendar.name.clone())),
        Edit::set(COLOR, Value::Str(calendar.color.to_string())),
        Edit::set(SORT_KEY, Value::Str(calendar.sort_key.clone())),
        Edit::set(DELETED_AT, Value::Null),
        Edit::set(DELETED_BY, Value::Null),
        Edit::set(CREATED_AT, ms(at)),
        Edit::set(UPDATED_AT, ms(at)),
    ];
    Ok(replica.create(
        &calendar.space,
        KIND_CALENDAR,
        SCHEMA_MAJOR,
        calendar.id,
        &edits,
        at,
    )?)
}

/// Read a calendar.
///
/// # Errors
/// [`CalendarError::WrongKind`], sync errors.
pub fn load_calendar<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    id: DocumentId,
) -> Result<Calendar, CalendarError> {
    let view = replica.view(id)?;
    check_kind(&view, KIND_CALENDAR)?;
    Ok(Calendar {
        id,
        space: view.space().clone(),
        name: str_of(&view, NAME).unwrap_or_default(),
        color: str_of(&view, COLOR).and_then(|c| c.parse().ok()),
        sort_key: str_of(&view, SORT_KEY).unwrap_or_default(),
        deleted_at: ts(view.value(DELETED_AT)),
        deleted_by: str_of(&view, DELETED_BY),
        schema: schema_of(&view),
        created_at: ts(view.value(CREATED_AT)),
        updated_at: ts(view.value(UPDATED_AT)),
        extra: unknown_fields(&view, |f| CALENDAR_FIELDS.contains(&f)),
    })
}

/// Change a calendar. `None` when nothing differs.
///
/// # Errors
/// Invalid name, [`CalendarError::ReadOnly`], sync errors.
pub fn update_calendar<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    patch: &CalendarPatch,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    load_calendar(replica, id)?;
    let mut edits = Vec::new();
    if let Some(n) = &patch.name {
        check_name(n)?;
        edits.push(Edit::set(NAME, Value::Str(n.clone())));
    }
    if let Some(c) = patch.color {
        edits.push(Edit::set(COLOR, Value::Str(c.to_string())));
    }
    if let Some(k) = &patch.sort_key {
        edits.push(Edit::set(SORT_KEY, Value::Str(k.clone())));
    }
    write(replica, id, edits, at)
}

/// Move a calendar to the trash (`deleted_at`, `deleted_by`); nothing is removed. Its events
/// keep their `calendar_id`; the app hides them with it.
///
/// # Errors
/// As [`update_calendar`].
pub fn delete_calendar<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    by: &str,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    load_calendar(replica, id)?;
    let edits = vec![
        Edit::set(DELETED_AT, ms(at)),
        Edit::set(DELETED_BY, Value::Str(by.to_owned())),
    ];
    write(replica, id, edits, at)
}

/// Take a calendar out of the trash.
///
/// # Errors
/// As [`update_calendar`].
pub fn restore_calendar<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    at: Timestamp,
) -> Result<Option<ChangeHash>, CalendarError> {
    load_calendar(replica, id)?;
    let edits = vec![
        Edit::set(DELETED_AT, Value::Null),
        Edit::set(DELETED_BY, Value::Null),
    ];
    write(replica, id, edits, at)
}
