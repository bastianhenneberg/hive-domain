//! A directory of people that builds itself: from mail correspondence and, with permission,
//! from the phone's address book. Used for address completion, event attendees and "who sent
//! this task". A base module: others refer to a contact by `(space, id)`; this crate depends on
//! no other domain crate.
//!
//! - One kind, `contact`. An **address entry** holds one canonical mail address; its id is
//!   derived from the address and a key of the space ([`address_id`]), so two devices that
//!   meet the same address offline create the same document. A **person** has no address and a
//!   random id.
//! - Entries join by one link field: merge and split are reversible, nothing is moved or
//!   deleted ([`merge`], [`split`]). The [`Directory`] groups them into contacts on reading.
//! - Every value keeps its origin: by hand (`manual/…`), from a phone's address book
//!   (`pb/<device>/…`), from mail (`obs/<account>/<device>/…`). By hand beats address book beats
//!   mail; an address book can only write its own family.
//! - Counts per mailbox and device: one mailbox is fetched by every device, so the counts of
//!   one mailbox are the most any device saw, never the sum.
//! - No mail content: an [`Observation`] has no field for subject, text or Message-ID.
//!
//! No I/O, no clock: time, ids and the key come as arguments.

mod address;
mod complete;
mod directory;
mod doc;
mod error;
mod fields;
mod key;
mod phonebook;
mod rekey;
mod vcard;
mod write;

pub use address::{Address, AddressError};
pub use complete::{Suggestion, suggest};
pub use directory::{
    AddressRow, Contact, ContactAddress, Directory, DirectoryHint, Resolved, Shown, Source,
};
pub use doc::{
    CardValues, ContactDoc, Link, Observed, PhonebookSource, load_contact, read_contact,
};
pub use error::ContactError;
pub use fields::{CardField, KIND_CONTACT};
pub use key::{AccountKey, IdKey, InvalidTag, Tag, account_key, address_id};
pub use phonebook::{DELETED_BY_PHONEBOOK, PhonebookEntry, PhonebookReport, sync_phonebook};
pub use rekey::ContactRekey;
pub use vcard::{
    MAX_VCARD_BYTES, VCard, VCardEmail, VCardError, VCardReport, apply_vcard, escape, parse_vcard,
    split_structured, structured, to_vcard, unescape,
};
pub use write::{
    CardPatch, ContactHint, Direction, HintField, MAX_NOTE, Manual, NewPerson, Observation,
    ObserveResult, TRASH_DAYS, conflict_hints, create_person, merge, observe, purge_due, restore,
    set_note, split, trash, update_contact,
};

/// Schema major of contact documents written by this version. A document with a higher major
/// is shown read-only ("please update").
pub const SCHEMA_MAJOR: i64 = 1;
