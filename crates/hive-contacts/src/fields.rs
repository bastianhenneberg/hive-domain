//! Field names. English, stable, only ever added (protocol draft, section 2.8).
//!
//! One kind, `contact`. Families keep the origin of every value apart, so a source can only
//! write its own family:
//!
//! - `obs/<account>/<device>/{sent,received,last,name}`: what one device saw in one mailbox.
//! - `manual/{name,n,org,title,note}`: typed by hand (or a vCard the person imported).
//! - `pb/<device>/{name,n,org,title,ref,emails,at}`: from the address book of that phone.
//! - `link/manual`, `link/phonebook`: which entry this one belongs to.
//! - `vcard/email/<address>`: group and parameters of an imported `EMAIL` line.

pub const KIND_CONTACT: &str = "contact";

pub const ADDRESS: &str = "address";
pub const DISPLAY: &str = "display";
pub const CREATED_AT: &str = "created_at";
pub const UPDATED_AT: &str = hive_record::UPDATED_AT;
pub const DELETED_AT: &str = "deleted_at";
pub const DELETED_BY: &str = "deleted_by";
pub const LINK_MANUAL: &str = "link/manual";
pub const LINK_PHONEBOOK: &str = "link/phonebook";
pub const VCARD_EXTRA: &str = "vcard_extra";
pub const VCARD_EMAIL: &str = "vcard/email/";
pub const MANUAL_NOTE: &str = "manual/note";

/// Fields with a fixed name this version knows.
pub const FIXED: &[&str] = &[
    hive_sync::doc::KIND_FIELD,
    hive_sync::doc::SCHEMA_FIELD,
    ADDRESS,
    DISPLAY,
    CREATED_AT,
    UPDATED_AT,
    DELETED_AT,
    DELETED_BY,
    LINK_MANUAL,
    LINK_PHONEBOOK,
    VCARD_EXTRA,
    MANUAL_NOTE,
];

/// First part of an observation key.
pub const OBS: &str = "obs";
/// Parts of an observation key.
pub const OBS_PARTS: &[&str] = &["sent", "received", "last", "name"];
/// Parts of an address-book source key.
pub const PB_PARTS: &[&str] = &["name", "n", "org", "title", "ref", "emails", "at"];

/// The card fields every source can carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CardField {
    /// `FN`: the name shown.
    Name,
    /// `N`, as vCard value text (`family;given;additional;prefix;suffix`, escaped).
    N,
    /// `ORG`, as vCard value text (`name;unit;…`, escaped).
    Org,
    /// `TITLE`.
    Title,
}

impl CardField {
    /// All of them, in display order.
    pub const ALL: [Self; 4] = [Self::Name, Self::N, Self::Org, Self::Title];

    /// Last part of the field name.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::N => "n",
            Self::Org => "org",
            Self::Title => "title",
        }
    }

    pub(crate) fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.key() == s)
    }

    pub(crate) fn max_len(self) -> usize {
        match self {
            Self::Name | Self::Title => 200,
            Self::N | Self::Org => 400,
        }
    }
}

pub fn manual(f: CardField) -> String {
    format!("manual/{}", f.key())
}

pub fn pb(device: &str, part: &str) -> String {
    format!("pb/{device}/{part}")
}

pub fn obs(account: &str, device: &str, part: &str) -> String {
    format!("{OBS}/{account}/{device}/{part}")
}
