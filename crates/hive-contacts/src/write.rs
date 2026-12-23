//! Writing: observations from mail, values by hand, merge and split, trash.

use hive_record::{ms, write};
use hive_sync::doc::{DocStore, Edit, Replica, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal, Space};
use jiff::{SignedDuration, Timestamp};

use crate::SCHEMA_MAJOR;
use crate::address::Address;
use crate::directory::Directory;
use crate::doc::{ContactDoc, Link, load_contact};
use crate::error::{ContactError, check_line, check_text};
use crate::fields::{
    ADDRESS, CREATED_AT, CardField, DELETED_AT, DELETED_BY, DISPLAY, KIND_CONTACT, LINK_MANUAL,
    MANUAL_NOTE, UPDATED_AT, manual, obs,
};
use crate::key::{AccountKey, IdKey, Tag, live_address_id};

/// Days a contact stays in the trash before it may be deleted for good (decision F6).
pub const TRASH_DAYS: i64 = 30;
/// Longest note.
pub const MAX_NOTE: usize = 10_000;

/// Direction of a mail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Sent by the person using the app.
    Sent,
    /// Received from the address.
    Received,
}

/// What the mail store tells about one address of one newly stored mail. There is no field
/// for subject, text or Message-ID: the directory holds no mail content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    /// The other side's address.
    pub address: Address,
    /// The display name in the header, if any. Dropped (not an error) when unusable.
    pub name: Option<String>,
    /// Direction.
    pub direction: Direction,
    /// The own mailbox ([`crate::account_key`]).
    pub account: AccountKey,
    /// This device.
    pub device: Tag,
    /// Date of the mail.
    pub at: Timestamp,
}

/// Result of [`observe`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObserveResult {
    /// The address entry.
    pub id: DocumentId,
    /// It was new on this device.
    pub created: bool,
    /// The observation was stored (false for an entry in the trash).
    pub recorded: bool,
}

/// Record one address of one newly stored mail: call once per new mail and address. Creates
/// the address entry under its derived id, or counts in the existing one. An entry in the trash
/// gets nothing: deleting a person means collecting nothing more about them.
///
/// # Errors
/// [`ContactError::NoFreeId`], [`ContactError::WrongKind`], [`ContactError::ReadOnly`], sync
/// errors.
pub fn observe<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    space: &Space,
    key: &IdKey,
    observation: &Observation,
    is_purged: &dyn Fn(DocumentId) -> bool,
    at: Timestamp,
) -> Result<ObserveResult, ContactError> {
    let id = live_address_id(key, &observation.address, is_purged).ok_or(ContactError::NoFreeId)?;
    let name = observation
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty() && check_line("name", n, CardField::Name.max_len()).is_ok());
    let (account, device) = (observation.account.as_str(), observation.device.as_str());
    let count_part = match observation.direction {
        Direction::Sent => "sent",
        Direction::Received => "received",
    };
    if replica.exists(id)? {
        let doc = load_contact(replica, id)?;
        if doc.is_deleted() {
            return Ok(ObserveResult {
                id,
                created: false,
                recorded: false,
            });
        }
        let own = doc
            .observed
            .iter()
            .find(|o| o.account == account && o.device == device);
        let count = own.map_or(0, |o| match observation.direction {
            Direction::Sent => o.sent,
            Direction::Received => o.received,
        });
        let last = own.and_then(|o| o.last);
        let mut edits = vec![Edit::set(
            obs(account, device, count_part),
            Value::Int(count + 1),
        )];
        if last.is_none_or(|l| observation.at >= l) {
            edits.push(Edit::set(obs(account, device, "last"), ms(observation.at)));
            if let Some(n) = name {
                edits.push(Edit::set(
                    obs(account, device, "name"),
                    Value::Str(n.into()),
                ));
            }
        }
        write(replica, id, edits, at, SCHEMA_MAJOR)?;
        return Ok(ObserveResult {
            id,
            created: false,
            recorded: true,
        });
    }
    let mut edits = new_address_edits(&observation.address, at);
    edits.push(Edit::set(obs(account, device, count_part), Value::Int(1)));
    edits.push(Edit::set(obs(account, device, "last"), ms(observation.at)));
    if let Some(n) = name {
        edits.push(Edit::set(
            obs(account, device, "name"),
            Value::Str(n.into()),
        ));
    }
    replica.create(space, KIND_CONTACT, SCHEMA_MAJOR, id, &edits, at)?;
    Ok(ObserveResult {
        id,
        created: true,
        recorded: true,
    })
}

pub(crate) fn new_address_edits(address: &Address, at: Timestamp) -> Vec<Edit> {
    vec![
        Edit::set(ADDRESS, Value::Str(address.canonical().to_owned())),
        Edit::set(DISPLAY, Value::Str(address.display().to_owned())),
        Edit::set(CREATED_AT, ms(at)),
        Edit::set(UPDATED_AT, ms(at)),
    ]
}

/// The address entry for `address`: existing, or created empty (no observation).
pub(crate) fn ensure_address<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    space: &Space,
    key: &IdKey,
    address: &Address,
    is_purged: &dyn Fn(DocumentId) -> bool,
    at: Timestamp,
) -> Result<(DocumentId, bool), ContactError> {
    let id = live_address_id(key, address, is_purged).ok_or(ContactError::NoFreeId)?;
    if replica.exists(id)? {
        load_contact(replica, id)?;
        return Ok((id, false));
    }
    replica.create(
        space,
        KIND_CONTACT,
        SCHEMA_MAJOR,
        id,
        &new_address_edits(address, at),
        at,
    )?;
    Ok((id, true))
}

/// A value typed by hand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Manual<T> {
    /// This value; it beats address book and mail.
    Set(T),
    /// Emptied on purpose; also beats address book and mail.
    Empty,
    /// No value by hand: address book or mail show through again.
    Inherit,
}

/// Changes by hand; `None` leaves a field alone. `n` and `org` are vCard value text
/// ([`crate::structured`] builds it from parts).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardPatch {
    /// `FN`.
    pub name: Option<Manual<String>>,
    /// `N`.
    pub n: Option<Manual<String>>,
    /// `ORG`.
    pub org: Option<Manual<String>>,
    /// `TITLE`.
    pub title: Option<Manual<String>>,
}

impl CardPatch {
    fn get(&self, f: CardField) -> Option<&Manual<String>> {
        match f {
            CardField::Name => self.name.as_ref(),
            CardField::N => self.n.as_ref(),
            CardField::Org => self.org.as_ref(),
            CardField::Title => self.title.as_ref(),
        }
    }
}

fn field_name(f: CardField) -> &'static str {
    match f {
        CardField::Name => "name",
        CardField::N => "n",
        CardField::Org => "org",
        CardField::Title => "title",
    }
}

pub(crate) fn card_edits(
    patch: &CardPatch,
    key_of: impl Fn(CardField) -> String,
) -> Result<Vec<Edit>, ContactError> {
    let mut edits = Vec::new();
    for f in CardField::ALL {
        let Some(m) = patch.get(f) else { continue };
        let value = match m {
            Manual::Set(s) => {
                check_line(field_name(f), s, f.max_len())?;
                if s.is_empty() {
                    Value::Str(String::new())
                } else {
                    Value::Str(s.clone())
                }
            }
            Manual::Empty => Value::Str(String::new()),
            Manual::Inherit => Value::Null,
        };
        edits.push(Edit::set(key_of(f), value));
    }
    Ok(edits)
}

/// A new entry without address (a person), with values by hand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewPerson {
    /// Id, created by the caller (`DocumentId::new`).
    pub id: DocumentId,
    /// Space; fixed for its life.
    pub space: Space,
    /// Values by hand.
    pub card: CardPatch,
    /// Note.
    pub note: String,
}

/// Create a person (an entry without address). Addresses join it with [`merge`].
///
/// # Errors
/// [`ContactError::ControlCharacters`], [`ContactError::TooLong`], sync errors.
pub fn create_person<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    person: &NewPerson,
    at: Timestamp,
) -> Result<ChangeHash, ContactError> {
    let mut edits = card_edits(&person.card, manual)?;
    check_text("note", &person.note, MAX_NOTE)?;
    if !person.note.is_empty() {
        edits.push(Edit::text(MANUAL_NOTE, person.note.clone()));
    }
    edits.push(Edit::set(CREATED_AT, ms(at)));
    edits.push(Edit::set(UPDATED_AT, ms(at)));
    Ok(replica.create(
        &person.space,
        KIND_CONTACT,
        SCHEMA_MAJOR,
        person.id,
        &edits,
        at,
    )?)
}

/// Change values by hand.
///
/// # Errors
/// [`ContactError::ControlCharacters`], [`ContactError::TooLong`], [`ContactError::ReadOnly`],
/// sync errors.
pub fn update_contact<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    patch: &CardPatch,
    at: Timestamp,
) -> Result<Option<ChangeHash>, ContactError> {
    let edits = card_edits(patch, manual)?;
    load_contact(replica, id)?;
    Ok(write(replica, id, edits, at, SCHEMA_MAJOR)?)
}

/// Set the note (merged with concurrent edits on other devices).
///
/// # Errors
/// [`ContactError::ControlCharacters`], [`ContactError::TooLong`], [`ContactError::ReadOnly`],
/// sync errors.
pub fn set_note<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    note: &str,
    at: Timestamp,
) -> Result<Option<ChangeHash>, ContactError> {
    check_text("note", note, MAX_NOTE)?;
    load_contact(replica, id)?;
    Ok(write(
        replica,
        id,
        vec![Edit::text(MANUAL_NOTE, note)],
        at,
        SCHEMA_MAJOR,
    )?)
}

/// Merge `member` into `into`: one field on `member`, undone by [`split`]. Nothing is moved or
/// deleted; references to `member` resolve to the merged contact.
///
/// # Errors
/// [`ContactError::SelfMerge`], [`ContactError::WrongKind`], [`ContactError::ReadOnly`], sync
/// errors.
pub fn merge<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    member: DocumentId,
    into: DocumentId,
    at: Timestamp,
) -> Result<Option<ChangeHash>, ContactError> {
    if member == into {
        return Err(ContactError::SelfMerge);
    }
    load_contact(replica, into)?;
    load_contact(replica, member)?;
    Ok(write(
        replica,
        member,
        vec![Edit::set(LINK_MANUAL, Link::To(into).value())],
        at,
        SCHEMA_MAJOR,
    )?)
}

/// Split `member` off its contact: "no link, on purpose", which also beats a link from an
/// address book. For an address, every entry of the same address is split. Undone by
/// [`merge`].
///
/// # Errors
/// [`ContactError::NotFound`], [`ContactError::ReadOnly`], sync errors.
pub fn split<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    directory: &Directory,
    member: DocumentId,
    at: Timestamp,
) -> Result<(), ContactError> {
    for id in directory.same_address(member)? {
        write(
            replica,
            id,
            vec![Edit::set(LINK_MANUAL, Link::Cleared.value())],
            at,
            SCHEMA_MAJOR,
        )?;
    }
    Ok(())
}

/// Put the whole contact of `id` into the trash (every member that is not there yet).
///
/// # Errors
/// [`ContactError::NotFound`], [`ContactError::ReadOnly`], sync errors.
pub fn trash<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    directory: &Directory,
    id: DocumentId,
    by: &str,
    at: Timestamp,
) -> Result<(), ContactError> {
    check_line("deleted_by", by, 200)?;
    for member in directory.group_of(id)? {
        if member.deleted_at.is_none() {
            trash_one(replica, member.id, by, at)?;
        }
    }
    Ok(())
}

pub(crate) fn trash_one<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    id: DocumentId,
    by: &str,
    at: Timestamp,
) -> Result<(), ContactError> {
    write(
        replica,
        id,
        vec![
            Edit::set(DELETED_AT, ms(at)),
            Edit::set(DELETED_BY, Value::Str(by.to_owned())),
        ],
        at,
        SCHEMA_MAJOR,
    )?;
    Ok(())
}

/// Take `id` out of the trash, with every member that went there at the same moment.
///
/// # Errors
/// [`ContactError::NotFound`], [`ContactError::ReadOnly`], sync errors.
pub fn restore<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    directory: &Directory,
    id: DocumentId,
    at: Timestamp,
) -> Result<(), ContactError> {
    let when = directory
        .doc(id)
        .ok_or(ContactError::NotFound(id))?
        .deleted_at;
    if when.is_none() {
        return Ok(());
    }
    for member in directory.group_of(id)? {
        if member.deleted_at == when {
            write(
                replica,
                member.id,
                vec![
                    Edit::set(DELETED_AT, Value::Null),
                    Edit::set(DELETED_BY, Value::Null),
                ],
                at,
                SCHEMA_MAJOR,
            )?;
        }
    }
    Ok(())
}

/// Entries whose time in the trash is over (decision F6): the app and the server may delete
/// them for good. Only then is the history of the document gone.
#[must_use]
pub fn purge_due(docs: &[ContactDoc], now: Timestamp) -> Vec<DocumentId> {
    let span = SignedDuration::from_hours(24 * TRASH_DAYS);
    docs.iter()
        .filter(|d| {
            d.deleted_at
                .and_then(|t| t.checked_add(span).ok())
                .is_some_and(|due| due <= now)
        })
        .map(|d| d.id)
        .collect()
}

/// Which field a conflict hint is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintField {
    /// The name typed by hand.
    Name,
    /// The link set by hand (merged into two different contacts on two devices).
    Link,
}

/// "Changed on two devices": the shown value and the others to adopt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactHint {
    /// The field.
    pub field: HintField,
    /// Shown value.
    pub current: String,
    /// The other value(s); equal values are not a conflict.
    pub others: Vec<String>,
}

/// Conflict hints of one entry. Fields where both devices wrote the same value give none.
///
/// # Errors
/// [`ContactError::WrongKind`], sync errors.
pub fn conflict_hints<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    id: DocumentId,
) -> Result<Vec<ContactHint>, ContactError> {
    let view = replica.view(id)?;
    crate::doc::read_contact(&view)?;
    let mut hints = Vec::new();
    for (field, name) in [
        (HintField::Name, manual(CardField::Name)),
        (HintField::Link, LINK_MANUAL.to_owned()),
    ] {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let current = view.value(&name).map(|v| text(&v)).unwrap_or_default();
        let mut others: Vec<String> = view
            .conflicts(&name)
            .iter()
            .map(text)
            .filter(|o| *o != current)
            .collect();
        others.sort();
        others.dedup();
        if !others.is_empty() {
            hints.push(ContactHint {
                field,
                current,
                others,
            });
        }
    }
    Ok(hints)
}
