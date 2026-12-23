//! The directory: contact documents grouped into contacts, in memory, without writing.
//!
//! Entries belong together when one links to the other (merge, address book), when they hold
//! the same canonical address (two keys, e.g. a device that joined a space late), or when an
//! address book entry lists an address that belongs to a contact already (two phones with the
//! same person). The root of a contact is the smallest id among its entries without a link;
//! a loop of links (two devices merged in opposite directions) is cut at its smallest id.

use std::collections::{BTreeMap, BTreeSet};

use hive_sync::envelope::DocumentId;
use jiff::Timestamp;

use crate::doc::{CardValues, ContactDoc, Link};
use crate::error::ContactError;
use crate::fields::CardField;

/// Longest chain of links that is followed.
const MAX_CHAIN: usize = 64;

/// Where a shown value comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// Typed by hand.
    Manual,
    /// From the address book of this phone (device tag).
    Phonebook(String),
    /// From a mail header.
    Mail,
}

/// A value with its source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// The value.
    pub value: String,
    /// Where it comes from.
    pub source: Source,
}

/// One address of a contact (all entries of the same canonical address together).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactAddress {
    /// Canonical address.
    pub address: String,
    /// As first seen.
    pub display: String,
    /// Entries holding it (usually one).
    pub ids: Vec<DocumentId>,
    /// Mails sent to it.
    pub sent: i64,
    /// Mails received from it.
    pub received: i64,
    /// Latest mail.
    pub last: Option<Timestamp>,
}

/// Something to show about a contact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectoryHint {
    /// Links formed a loop (merged in opposite directions on two devices); cut at the root.
    LinkLoop,
}

/// A contact: a root entry and the entries that belong to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contact {
    /// Root entry; references to any member resolve here.
    pub id: DocumentId,
    /// Live entries, root first, then by id.
    pub members: Vec<DocumentId>,
    /// `FN`.
    pub name: Option<Shown>,
    /// `N` (vCard value text).
    pub n: Option<Shown>,
    /// `ORG` (vCard value text).
    pub org: Option<Shown>,
    /// `TITLE`.
    pub title: Option<Shown>,
    /// Note by hand.
    pub note: String,
    /// Kept vCard lines (of the root, or the first member that has some).
    pub vcard_extra: Vec<String>,
    /// Addresses, by canonical address.
    pub addresses: Vec<ContactAddress>,
    /// Mails sent, over all addresses.
    pub sent: i64,
    /// Mails received, over all addresses.
    pub received: i64,
    /// Latest mail.
    pub last: Option<Timestamp>,
    /// Hints.
    pub hints: Vec<DirectoryHint>,
}

impl Contact {
    /// The name of the person: `FN`, else given and family name from `N`. `None` when only
    /// the address is known.
    #[must_use]
    pub fn person_name(&self) -> Option<String> {
        if let Some(n) = &self.name {
            return Some(n.value.clone());
        }
        let n = self.n.as_ref()?;
        let parts = crate::vcard::split_structured(&n.value);
        let given = parts.get(1).map_or("", String::as_str);
        let family = parts.first().map_or("", String::as_str);
        let joined = format!("{given} {family}");
        let joined = joined.trim();
        (!joined.is_empty()).then(|| joined.to_owned())
    }

    /// The name to show: [`Contact::person_name`], else the first address.
    #[must_use]
    pub fn display_name(&self) -> String {
        self.person_name().unwrap_or_else(|| {
            self.addresses
                .first()
                .map(|a| a.display.clone())
                .unwrap_or_default()
        })
    }
}

/// What an id refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolved<'a> {
    /// A live contact.
    Contact(&'a Contact),
    /// The entry or its contact is in the trash.
    Trashed,
    /// Not known (never seen, or deleted for good).
    Unknown,
}

/// One row per address and contact, for completion and the app's derived table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressRow {
    /// Root of the contact.
    pub contact: DocumentId,
    /// Canonical address.
    pub address: String,
    /// As first seen.
    pub display: String,
    /// Name of the contact.
    pub name: String,
    /// Mails sent to the address.
    pub sent: i64,
    /// Mails received from the address.
    pub received: i64,
    /// Latest mail.
    pub last: Option<Timestamp>,
    /// Lowercase name of the person (empty when only the address is known), for matching words.
    pub(crate) name_lower: String,
}

/// All contacts of a space, built from its contact documents.
#[derive(Clone, Debug, Default)]
pub struct Directory {
    docs: BTreeMap<DocumentId, ContactDoc>,
    root_of: BTreeMap<DocumentId, DocumentId>,
    groups: BTreeMap<DocumentId, Vec<DocumentId>>,
    contacts: BTreeMap<DocumentId, Contact>,
}

struct UnionFind(BTreeMap<DocumentId, DocumentId>);

impl UnionFind {
    fn find(&mut self, id: DocumentId) -> DocumentId {
        let mut cur = id;
        while let Some(&p) = self.0.get(&cur) {
            if p == cur {
                break;
            }
            cur = p;
        }
        // Path compression.
        let mut walk = id;
        while let Some(&p) = self.0.get(&walk) {
            if p == walk {
                break;
            }
            self.0.insert(walk, cur);
            walk = p;
        }
        cur
    }

    fn union(&mut self, a: DocumentId, b: DocumentId) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
            self.0.insert(hi, lo);
        }
    }
}

impl Directory {
    /// Build the directory from every contact document of a space (trash included).
    #[must_use]
    pub fn new(docs: impl IntoIterator<Item = ContactDoc>) -> Self {
        let docs: BTreeMap<DocumentId, ContactDoc> = docs.into_iter().map(|d| (d.id, d)).collect();
        let mut uf = UnionFind(docs.keys().map(|id| (*id, *id)).collect());
        let mut by_address: BTreeMap<&str, Vec<DocumentId>> = BTreeMap::new();
        for d in docs.values() {
            if let Some(a) = &d.address {
                by_address.entry(a).or_default().push(d.id);
            }
        }
        for d in docs.values() {
            if let Some(p) = d.parent().filter(|p| docs.contains_key(p)) {
                uf.union(d.id, p);
            }
            for source in d.phonebook.iter().filter(|s| s.is_active()) {
                for email in &source.emails {
                    for other in by_address.get(email.as_str()).into_iter().flatten() {
                        if docs
                            .get(other)
                            .is_some_and(|o| o.link_manual != Link::Cleared)
                        {
                            uf.union(d.id, *other);
                        }
                    }
                }
            }
        }
        for ids in by_address.values() {
            for pair in ids.windows(2) {
                uf.union(pair[0], pair[1]);
            }
        }
        let (terminals, looped) = terminals(&docs);
        let mut groups: BTreeMap<DocumentId, Vec<DocumentId>> = BTreeMap::new();
        for id in docs.keys() {
            groups.entry(uf.find(*id)).or_default().push(*id);
        }
        let mut root_of = BTreeMap::new();
        let mut by_root = BTreeMap::new();
        let mut contacts = BTreeMap::new();
        for members in groups.into_values() {
            let live = |id: &&DocumentId| docs.get(*id).is_some_and(|d| !d.is_deleted());
            let pick = |ids: &mut dyn Iterator<Item = &DocumentId>| ids.min().copied();
            let root = pick(
                &mut members
                    .iter()
                    .filter(|id| terminals.contains(id))
                    .filter(live),
            )
            .or_else(|| pick(&mut members.iter().filter(|id| terminals.contains(id))))
            .or_else(|| pick(&mut members.iter()));
            let Some(root) = root else { continue };
            for m in &members {
                root_of.insert(*m, root);
            }
            if docs.get(&root).is_some_and(|d| !d.is_deleted()) {
                let has_loop = members.iter().any(|m| looped.contains(m));
                contacts.insert(root, build_contact(&docs, root, &members, has_loop));
            }
            by_root.insert(root, members);
        }
        Self {
            docs,
            root_of,
            groups: by_root,
            contacts,
        }
    }

    /// One document.
    #[must_use]
    pub fn doc(&self, id: DocumentId) -> Option<&ContactDoc> {
        self.docs.get(&id)
    }

    /// All documents.
    pub fn docs(&self) -> impl Iterator<Item = &ContactDoc> {
        self.docs.values()
    }

    /// What `id` refers to: the contact, "in the trash", or "unknown".
    #[must_use]
    pub fn resolve(&self, id: DocumentId) -> Resolved<'_> {
        let Some(doc) = self.docs.get(&id) else {
            return Resolved::Unknown;
        };
        if doc.is_deleted() {
            return Resolved::Trashed;
        }
        match self.root_of.get(&id).and_then(|r| self.contacts.get(r)) {
            Some(c) => Resolved::Contact(c),
            None => Resolved::Trashed,
        }
    }

    /// Live contacts, by root id.
    pub fn contacts(&self) -> impl Iterator<Item = &Contact> {
        self.contacts.values()
    }

    /// One row per address of every live contact.
    #[must_use]
    pub fn rows(&self) -> Vec<AddressRow> {
        let mut rows = Vec::new();
        for c in self.contacts.values() {
            let name = c.display_name();
            // Only a real name is searched by words: the address fallback would make every
            // domain word ("example") match.
            let name_lower = c.person_name().unwrap_or_default().to_lowercase();
            for a in &c.addresses {
                rows.push(AddressRow {
                    contact: c.id,
                    address: a.address.clone(),
                    display: a.display.clone(),
                    name: name.clone(),
                    sent: a.sent,
                    received: a.received,
                    last: a.last,
                    name_lower: name_lower.clone(),
                });
            }
        }
        rows
    }

    /// Every document of the contact of `id`, trash included.
    ///
    /// # Errors
    /// [`ContactError::NotFound`].
    pub fn group_of(&self, id: DocumentId) -> Result<Vec<&ContactDoc>, ContactError> {
        let root = self.root_of.get(&id).ok_or(ContactError::NotFound(id))?;
        Ok(self
            .groups
            .get(root)
            .into_iter()
            .flatten()
            .filter_map(|m| self.docs.get(m))
            .collect())
    }

    /// `id` and every other entry of the same canonical address.
    ///
    /// # Errors
    /// [`ContactError::NotFound`].
    pub fn same_address(&self, id: DocumentId) -> Result<Vec<DocumentId>, ContactError> {
        let doc = self.docs.get(&id).ok_or(ContactError::NotFound(id))?;
        let Some(address) = &doc.address else {
            return Ok(vec![id]);
        };
        Ok(self
            .docs
            .values()
            .filter(|d| d.address.as_ref() == Some(address))
            .map(|d| d.id)
            .collect())
    }

    /// The entry that holds the address-book entry `reference` of `device`.
    #[must_use]
    pub fn by_phonebook_ref(&self, device: &str, reference: &str) -> Option<&ContactDoc> {
        self.docs.values().find(|d| {
            d.phonebook
                .iter()
                .any(|s| s.device == device && s.reference.as_deref() == Some(reference))
        })
    }
}

/// Entries without a link inside the directory, plus the smallest id of every loop; and the
/// entries that were part of a loop.
fn terminals(
    docs: &BTreeMap<DocumentId, ContactDoc>,
) -> (BTreeSet<DocumentId>, BTreeSet<DocumentId>) {
    let mut terminal = BTreeSet::new();
    let mut looped = BTreeSet::new();
    for d in docs.values() {
        let mut path: Vec<DocumentId> = vec![d.id];
        let mut cur = d;
        loop {
            match cur.parent().filter(|p| docs.contains_key(p)) {
                None => {
                    terminal.insert(cur.id);
                    break;
                }
                Some(p) => {
                    if let Some(pos) = path.iter().position(|x| *x == p) {
                        let cycle = &path[pos..];
                        if let Some(min) = cycle.iter().min() {
                            terminal.insert(*min);
                        }
                        looped.extend(cycle.iter().copied());
                        break;
                    }
                    if path.len() >= MAX_CHAIN {
                        terminal.insert(cur.id);
                        break;
                    }
                    path.push(p);
                    match docs.get(&p) {
                        Some(next) => cur = next,
                        None => break,
                    }
                }
            }
        }
    }
    (terminal, looped)
}

fn build_contact(
    docs: &BTreeMap<DocumentId, ContactDoc>,
    root: DocumentId,
    members: &[DocumentId],
    has_loop: bool,
) -> Contact {
    let mut order: Vec<&ContactDoc> = members
        .iter()
        .filter_map(|m| docs.get(m))
        .filter(|d| !d.is_deleted())
        .collect();
    order.sort_by_key(|d| (d.id != root, d.id));
    let shown = |f: CardField| shown_value(&order, f);
    let mut addresses: BTreeMap<String, ContactAddress> = BTreeMap::new();
    let mut counts: BTreeMap<String, BTreeMap<String, (i64, i64)>> = BTreeMap::new();
    for d in &order {
        let Some(a) = &d.address else { continue };
        let entry = addresses
            .entry(a.clone())
            .or_insert_with(|| ContactAddress {
                address: a.clone(),
                display: d.display.clone().unwrap_or_else(|| a.clone()),
                ids: Vec::new(),
                sent: 0,
                received: 0,
                last: None,
            });
        entry.ids.push(d.id);
        let per_account = counts.entry(a.clone()).or_default();
        for o in &d.observed {
            entry.last = entry.last.max(o.last);
            // One mailbox is fetched by every device: the most any device saw, never the sum.
            let c = per_account.entry(o.account.clone()).or_insert((0, 0));
            c.0 = c.0.max(o.sent);
            c.1 = c.1.max(o.received);
        }
    }
    for (a, per_account) in &counts {
        if let Some(entry) = addresses.get_mut(a) {
            // Different mailboxes see different mails: those add up.
            entry.sent = per_account.values().map(|c| c.0).sum();
            entry.received = per_account.values().map(|c| c.1).sum();
        }
    }
    let addresses: Vec<ContactAddress> = addresses.into_values().collect();
    Contact {
        id: root,
        members: order.iter().map(|d| d.id).collect(),
        name: shown(CardField::Name).or_else(|| mail_name(&order)),
        n: shown(CardField::N),
        org: shown(CardField::Org),
        title: shown(CardField::Title),
        note: order
            .iter()
            .map(|d| d.note.as_str())
            .find(|n| !n.is_empty())
            .unwrap_or_default()
            .to_owned(),
        vcard_extra: order
            .iter()
            .map(|d| &d.vcard_extra)
            .find(|x| !x.is_empty())
            .cloned()
            .unwrap_or_default(),
        sent: addresses.iter().map(|a| a.sent).sum(),
        received: addresses.iter().map(|a| a.received).sum(),
        last: addresses.iter().filter_map(|a| a.last).max(),
        addresses,
        hints: if has_loop {
            vec![DirectoryHint::LinkLoop]
        } else {
            Vec::new()
        },
    }
}

/// By hand beats address book beats mail; within a source the root first, then by id; within
/// the address books the most recently read phone.
fn shown_value(order: &[&ContactDoc], f: CardField) -> Option<Shown> {
    for d in order {
        if let Some(v) = d.manual.get(f) {
            if v.is_empty() {
                return None;
            }
            return Some(Shown {
                value: v.to_owned(),
                source: Source::Manual,
            });
        }
    }
    for d in order {
        let mut sources: Vec<_> = d.phonebook.iter().filter(|s| s.is_active()).collect();
        sources.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.device.cmp(&b.device)));
        for s in sources {
            if let Some(v) = card_value(&s.card, f) {
                return Some(Shown {
                    value: v.to_owned(),
                    source: Source::Phonebook(s.device.clone()),
                });
            }
        }
    }
    None
}

fn card_value(card: &CardValues, f: CardField) -> Option<&str> {
    card.get(f).filter(|v| !v.is_empty())
}

/// The display name of the most recent mail.
fn mail_name(order: &[&ContactDoc]) -> Option<Shown> {
    order
        .iter()
        .flat_map(|d| d.observed.iter())
        .filter(|o| o.name.is_some())
        .max_by(|a, b| {
            a.last
                .cmp(&b.last)
                .then_with(|| b.account.cmp(&a.account))
                .then_with(|| b.device.cmp(&a.device))
        })
        .and_then(|o| o.name.clone())
        .map(|value| Shown {
            value,
            source: Source::Mail,
        })
}
