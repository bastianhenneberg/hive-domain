//! The address book of a phone, with permission. It writes only its own family
//! (`pb/<device>/…`, `link/phonebook`), so it can never overwrite what was typed by hand.

use std::collections::BTreeSet;

use hive_record::{ms, write};
use hive_sync::doc::{DocStore, Edit, Replica, Value};
use hive_sync::envelope::{DocumentId, OutboxStore, Seal, Space};
use jiff::Timestamp;

use crate::SCHEMA_MAJOR;
use crate::address::Address;
use crate::directory::Directory;
use crate::doc::ContactDoc;
use crate::error::{ContactError, check_line};
use crate::fields::{
    CREATED_AT, CardField, KIND_CONTACT, LINK_PHONEBOOK, PB_PARTS, UPDATED_AT, pb,
};
use crate::key::{IdKey, Tag};
use crate::write::{ensure_address, trash_one};

/// Who withdrew an entry: shown as `deleted_by`.
pub const DELETED_BY_PHONEBOOK: &str = "phonebook";

/// One entry as the phone's contacts API gives it. Only what the directory needs: no phone
/// numbers, no postal addresses, no notes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhonebookEntry {
    /// The platform's key of the entry (Android lookup key, iOS identifier).
    pub key: String,
    /// Name shown.
    pub name: Option<String>,
    /// Given name.
    pub given: Option<String>,
    /// Family name.
    pub family: Option<String>,
    /// Organization.
    pub org: Option<String>,
    /// Job title.
    pub title: Option<String>,
    /// Mail addresses as stored on the phone.
    pub emails: Vec<String>,
}

/// What a run of [`sync_phonebook`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhonebookReport {
    /// New entries (persons).
    pub created: usize,
    /// Entries that were there already.
    pub updated: usize,
    /// Entries this phone no longer has: its values withdrawn.
    pub withdrawn: usize,
    /// Entries put into the trash because nothing else was left in them.
    pub trashed: usize,
    /// Address-book entries without a usable mail address (not taken over).
    pub skipped_no_email: usize,
    /// Mail addresses that could not be read (skipped, the entry still counts).
    pub invalid_emails: usize,
}

/// Bring the address book of `device` into the directory. With `complete`, entries that are no
/// longer listed are withdrawn: their address-book values are removed; a person with nothing
/// else in it goes into the trash, as does an address that only the address book had brought.
/// Addresses with mail observations stay.
///
/// # Errors
/// [`ContactError::ControlCharacters`], [`ContactError::TooLong`], [`ContactError::ReadOnly`],
/// sync errors. Entries already written stay written (each is its own document).
#[expect(
    clippy::too_many_arguments,
    reason = "every argument is a separate input of the run"
)]
pub fn sync_phonebook<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    directory: &Directory,
    space: &Space,
    key: &IdKey,
    device: &Tag,
    entries: &[PhonebookEntry],
    complete: bool,
    new_id: &mut dyn FnMut() -> DocumentId,
    is_purged: &dyn Fn(DocumentId) -> bool,
    at: Timestamp,
) -> Result<PhonebookReport, ContactError> {
    let dev = device.as_str();
    let mut report = PhonebookReport::default();
    let mut seen = BTreeSet::new();
    for entry in entries {
        check_line("key", &entry.key, 256)?;
        let mut emails: Vec<Address> = Vec::new();
        for e in &entry.emails {
            match Address::parse(e) {
                Ok(a) if !emails.iter().any(|x| x.canonical() == a.canonical()) => emails.push(a),
                Ok(_) => {}
                Err(_) => report.invalid_emails += 1,
            }
        }
        if emails.is_empty() {
            report.skipped_no_email += 1;
            continue;
        }
        seen.insert(entry.key.as_str());
        let mut edits = entry_edits(entry, dev, &emails, at)?;
        let person = if let Some(doc) = directory.by_phonebook_ref(dev, &entry.key) {
            report.updated += 1;
            write(replica, doc.id, edits, at, SCHEMA_MAJOR)?;
            doc.id
        } else {
            report.created += 1;
            let id = new_id();
            edits.push(Edit::set(CREATED_AT, ms(at)));
            edits.push(Edit::set(UPDATED_AT, ms(at)));
            replica.create(space, KIND_CONTACT, SCHEMA_MAJOR, id, &edits, at)?;
            id
        };
        for a in &emails {
            let (id, _) = ensure_address(replica, space, key, a, is_purged, at)?;
            write(
                replica,
                id,
                vec![Edit::set(LINK_PHONEBOOK, Value::Str(person.to_string()))],
                at,
                SCHEMA_MAJOR,
            )?;
        }
    }
    if complete {
        for doc in directory.docs() {
            let gone = doc.phonebook.iter().any(|s| {
                s.device == dev && s.reference.as_deref().is_some_and(|r| !seen.contains(r))
            });
            if gone {
                withdraw(replica, directory, doc, dev, &mut report, at)?;
            }
        }
    }
    Ok(report)
}

fn entry_edits(
    entry: &PhonebookEntry,
    dev: &str,
    emails: &[Address],
    at: Timestamp,
) -> Result<Vec<Edit>, ContactError> {
    let n = if entry.given.is_some() || entry.family.is_some() {
        Some(crate::vcard::structured(&[
            entry.family.as_deref().unwrap_or_default(),
            entry.given.as_deref().unwrap_or_default(),
            "",
            "",
            "",
        ]))
    } else {
        None
    };
    let org = entry.org.as_deref().map(|o| crate::vcard::structured(&[o]));
    let values = [
        (CardField::Name, entry.name.clone()),
        (CardField::N, n),
        (CardField::Org, org),
        (CardField::Title, entry.title.clone()),
    ];
    let mut edits = Vec::new();
    for (f, v) in values {
        let v = v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        if let Some(s) = &v {
            check_line(f.key(), s, f.max_len())?;
        }
        edits.push(Edit::set(
            pb(dev, f.key()),
            v.map_or(Value::Null, Value::Str),
        ));
    }
    let canon: Vec<&str> = emails.iter().map(Address::canonical).collect();
    edits.push(Edit::set(pb(dev, "ref"), Value::Str(entry.key.clone())));
    edits.push(Edit::set(pb(dev, "emails"), Value::Str(canon.join("\n"))));
    edits.push(Edit::set(pb(dev, "at"), ms(at)));
    Ok(edits)
}

/// Remove what the address book of `dev` contributed to `doc`.
fn withdraw<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    directory: &Directory,
    doc: &ContactDoc,
    dev: &str,
    report: &mut PhonebookReport,
    at: Timestamp,
) -> Result<(), ContactError> {
    report.withdrawn += 1;
    let edits = PB_PARTS
        .iter()
        .map(|p| Edit::set(pb(dev, p), Value::Null))
        .collect();
    write(replica, doc.id, edits, at, SCHEMA_MAJOR)?;
    let others: BTreeSet<&str> = doc
        .phonebook
        .iter()
        .filter(|s| s.device != dev && s.is_active())
        .flat_map(|s| s.emails.iter().map(String::as_str))
        .collect();
    let mine = doc
        .phonebook
        .iter()
        .find(|s| s.device == dev)
        .map(|s| s.emails.clone())
        .unwrap_or_default();
    for email in mine.iter().filter(|e| !others.contains(e.as_str())) {
        for address in directory
            .docs()
            .filter(|d| d.address.as_deref() == Some(email.as_str()))
            .filter(|d| d.link_phonebook == Some(doc.id))
        {
            write(
                replica,
                address.id,
                vec![Edit::set(LINK_PHONEBOOK, Value::Null)],
                at,
                SCHEMA_MAJOR,
            )?;
            let only_from_book = address.observed.is_empty()
                && !address.has_manual()
                && address.phonebook.is_empty()
                && !address.is_deleted();
            if only_from_book {
                trash_one(replica, address.id, DELETED_BY_PHONEBOOK, at)?;
                report.trashed += 1;
            }
        }
    }
    let rest = doc
        .phonebook
        .iter()
        .any(|s| s.device != dev && s.is_active());
    if !doc.has_manual() && !rest && doc.address.is_none() && !doc.is_deleted() {
        trash_one(replica, doc.id, DELETED_BY_PHONEBOOK, at)?;
        report.trashed += 1;
    }
    Ok(())
}
