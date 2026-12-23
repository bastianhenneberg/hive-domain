//! One contact document as read.

use std::collections::BTreeMap;

use hive_record::ts;
use hive_sync::doc::{DocStore, DocView, KIND_FIELD, Replica, SCHEMA_FIELD, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal, Space};
use jiff::Timestamp;

use crate::error::ContactError;
use crate::fields::{
    ADDRESS, CREATED_AT, CardField, DELETED_AT, DELETED_BY, DISPLAY, FIXED, KIND_CONTACT,
    LINK_MANUAL, LINK_PHONEBOOK, MANUAL_NOTE, OBS_PARTS, PB_PARTS, UPDATED_AT, VCARD_EMAIL,
    VCARD_EXTRA,
};

/// Card values of one source. `Some("")` means "emptied on purpose" (only by hand).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardValues {
    /// `FN`.
    pub name: Option<String>,
    /// `N` as vCard value text.
    pub n: Option<String>,
    /// `ORG` as vCard value text.
    pub org: Option<String>,
    /// `TITLE`.
    pub title: Option<String>,
}

impl CardValues {
    /// The value of one field.
    #[must_use]
    pub fn get(&self, f: CardField) -> Option<&str> {
        match f {
            CardField::Name => self.name.as_deref(),
            CardField::N => self.n.as_deref(),
            CardField::Org => self.org.as_deref(),
            CardField::Title => self.title.as_deref(),
        }
    }

    pub(crate) fn slot(&mut self, f: CardField) -> &mut Option<String> {
        match f {
            CardField::Name => &mut self.name,
            CardField::N => &mut self.n,
            CardField::Org => &mut self.org,
            CardField::Title => &mut self.title,
        }
    }

    /// Whether any field holds something (an emptied field counts: it is a decision by hand).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        CardField::ALL.iter().all(|f| self.get(*f).is_none())
    }
}

/// What one device saw of one address in one mailbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed {
    /// Account key (same on every device for the same mailbox).
    pub account: String,
    /// Device tag.
    pub device: String,
    /// Mails sent to the address.
    pub sent: i64,
    /// Mails received from the address.
    pub received: i64,
    /// Date of the latest of them.
    pub last: Option<Timestamp>,
    /// Display name in the latest of them.
    pub name: Option<String>,
}

/// What the address book of one phone says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhonebookSource {
    /// Device tag of the phone.
    pub device: String,
    /// Key of the entry in that address book.
    pub reference: Option<String>,
    /// Its card values.
    pub card: CardValues,
    /// Its addresses (canonical).
    pub emails: Vec<String>,
    /// When it was last read.
    pub at: Option<Timestamp>,
}

impl PhonebookSource {
    /// Whether this phone still contributes anything.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.reference.is_some()
    }
}

/// A link field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Link {
    /// Not set.
    #[default]
    Unset,
    /// Set to "no link" on purpose (split).
    Cleared,
    /// Belongs to this entry.
    To(DocumentId),
}

impl Link {
    fn read(v: Option<Value>) -> Self {
        match v {
            Some(Value::Str(s)) if s.is_empty() => Self::Cleared,
            Some(Value::Str(s)) => s.parse().map_or(Self::Unset, Self::To),
            _ => Self::Unset,
        }
    }

    pub(crate) fn value(self) -> Value {
        match self {
            Self::Unset => Value::Null,
            Self::Cleared => Value::Str(String::new()),
            Self::To(id) => Value::Str(id.to_string()),
        }
    }
}

/// A contact document as read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactDoc {
    /// Id.
    pub id: DocumentId,
    /// Space.
    pub space: Space,
    /// Canonical address (address entries only).
    pub address: Option<String>,
    /// The address as first seen.
    pub display: Option<String>,
    /// Observations, one per account and device.
    pub observed: Vec<Observed>,
    /// Values typed by hand.
    pub manual: CardValues,
    /// Note typed by hand (merged text).
    pub note: String,
    /// Address-book sources, one per phone.
    pub phonebook: Vec<PhonebookSource>,
    /// Link set by hand (merge, split).
    pub link_manual: Link,
    /// Link set by an address book.
    pub link_phonebook: Option<DocumentId>,
    /// vCard lines this version does not map, kept verbatim (unfolded).
    pub vcard_extra: Vec<String>,
    /// Group and parameters of imported `EMAIL` lines, by canonical address.
    pub vcard_email: BTreeMap<String, String>,
    /// In the trash since.
    pub deleted_at: Option<Timestamp>,
    /// Who put it there.
    pub deleted_by: Option<String>,
    /// Display only.
    pub created_at: Option<Timestamp>,
    /// Display only.
    pub updated_at: Option<Timestamp>,
    /// Schema major.
    pub schema: i64,
    /// Fields this version does not know (from a newer app). Never written by this version.
    pub extra: BTreeMap<String, Value>,
    /// Heads this was read at.
    pub heads: Vec<ChangeHash>,
}

impl ContactDoc {
    /// Whether this version may only show it.
    #[must_use]
    pub fn read_only(&self) -> bool {
        self.schema > crate::SCHEMA_MAJOR
    }

    /// Whether it is in the trash.
    #[must_use]
    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }

    /// The link that counts: by hand, else from an address book.
    #[must_use]
    pub fn parent(&self) -> Option<DocumentId> {
        match self.link_manual {
            Link::To(id) => Some(id),
            Link::Cleared => None,
            Link::Unset => self.link_phonebook,
        }
    }

    /// Whether anything in it was typed by hand (or linked by hand).
    #[must_use]
    pub fn has_manual(&self) -> bool {
        !self.manual.is_empty()
            || !self.note.is_empty()
            || self.link_manual != Link::Unset
            || !self.vcard_extra.is_empty()
    }
}

/// Read a contact document from a view.
///
/// # Errors
/// [`ContactError::WrongKind`].
pub fn read_contact(view: &DocView) -> Result<ContactDoc, ContactError> {
    let id = view.id();
    if view
        .value(KIND_FIELD)
        .and_then(|v| v.as_str().map(str::to_owned))
        != Some(KIND_CONTACT.to_owned())
    {
        return Err(ContactError::WrongKind(id));
    }
    let str_of = |f: &str| view.value(f).and_then(|v| v.as_str().map(str::to_owned));
    let mut doc = ContactDoc {
        id,
        space: view.space().clone(),
        address: str_of(ADDRESS),
        display: str_of(DISPLAY),
        observed: Vec::new(),
        manual: CardValues::default(),
        note: view.text(MANUAL_NOTE).unwrap_or_default(),
        phonebook: Vec::new(),
        link_manual: Link::read(view.value(LINK_MANUAL)),
        link_phonebook: str_of(LINK_PHONEBOOK).and_then(|s| s.parse().ok()),
        vcard_extra: str_of(VCARD_EXTRA)
            .map(|s| s.lines().map(str::to_owned).collect())
            .unwrap_or_default(),
        vcard_email: BTreeMap::new(),
        deleted_at: ts(view.value(DELETED_AT)),
        deleted_by: str_of(DELETED_BY),
        created_at: ts(view.value(CREATED_AT)),
        updated_at: ts(view.value(UPDATED_AT)),
        schema: view
            .value(SCHEMA_FIELD)
            .and_then(|v| v.as_int())
            .unwrap_or_default(),
        extra: BTreeMap::new(),
        heads: view.heads().to_vec(),
    };
    let mut observed: BTreeMap<(String, String), Observed> = BTreeMap::new();
    let mut phonebook: BTreeMap<String, PhonebookSource> = BTreeMap::new();
    for field in view.fields() {
        if FIXED.contains(&field.as_str()) {
            continue;
        }
        let value = view.value(&field);
        if read_family(
            &field,
            value.as_ref(),
            &mut doc,
            &mut observed,
            &mut phonebook,
        ) {
            continue;
        }
        let v = view
            .text(&field)
            .map_or_else(|| value.unwrap_or(Value::Unsupported), Value::Str);
        doc.extra.insert(field, v);
    }
    // An observation without any value was moved to another account key (see `ContactRekey`).
    doc.observed = observed
        .into_values()
        .filter(|o| o.sent != 0 || o.received != 0 || o.last.is_some() || o.name.is_some())
        .collect();
    doc.phonebook = phonebook.into_values().collect();
    Ok(doc)
}

/// Sort a known family field into the document; false when it is not one.
fn read_family(
    field: &str,
    value: Option<&Value>,
    doc: &mut ContactDoc,
    observed: &mut BTreeMap<(String, String), Observed>,
    phonebook: &mut BTreeMap<String, PhonebookSource>,
) -> bool {
    let text = || value.and_then(Value::as_str).map(str::to_owned);
    if let Some(addr) = field.strip_prefix(VCARD_EMAIL) {
        return match text() {
            Some(t) => {
                doc.vcard_email.insert(addr.to_owned(), t);
                true
            }
            None => value.is_none_or(|v| *v == Value::Null),
        };
    }
    let parts: Vec<&str> = field.split('/').collect();
    match parts.as_slice() {
        ["manual", key] => {
            let Some(f) = CardField::from_key(key) else {
                return false;
            };
            *doc.manual.slot(f) = text();
            true
        }
        ["obs", account, device, part]
            if OBS_PARTS.contains(part) && !account.is_empty() && !device.is_empty() =>
        {
            let o = observed
                .entry(((*account).to_owned(), (*device).to_owned()))
                .or_insert_with(|| Observed {
                    account: (*account).to_owned(),
                    device: (*device).to_owned(),
                    sent: 0,
                    received: 0,
                    last: None,
                    name: None,
                });
            let int = value.and_then(Value::as_int);
            match *part {
                "sent" => o.sent = int.unwrap_or(0),
                "received" => o.received = int.unwrap_or(0),
                "last" => o.last = ts(value.cloned()),
                _ => o.name = text(),
            }
            true
        }
        ["pb", device, part] if PB_PARTS.contains(part) && !device.is_empty() => {
            let s = phonebook
                .entry((*device).to_owned())
                .or_insert_with(|| PhonebookSource {
                    device: (*device).to_owned(),
                    ..PhonebookSource::default()
                });
            match *part {
                "ref" => s.reference = text(),
                "emails" => {
                    s.emails = text()
                        .map(|t| t.lines().map(str::to_owned).collect())
                        .unwrap_or_default();
                }
                "at" => s.at = ts(value.cloned()),
                key => {
                    if let Some(f) = CardField::from_key(key) {
                        *s.card.slot(f) = text();
                    }
                }
            }
            true
        }
        _ => false,
    }
}

/// Load one contact document.
///
/// # Errors
/// [`ContactError::WrongKind`], sync errors.
pub fn load_contact<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    id: DocumentId,
) -> Result<ContactDoc, ContactError> {
    read_contact(&replica.view(id)?)
}
