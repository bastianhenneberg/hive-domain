//! vCard as a view (RFC 6350; version 3.0 is read too). Export is always 4.0.
//!
//! An own small line reader, because vCard has groups (`item1.EMAIL`), which iCalendar
//! readers refuse. Lines this version does not map are kept verbatim. The export carries
//! `X-HIVE-HEADS`, `X-HIVE-EMAILS` and an `X-HIVE-ID` on every `EMAIL` line, so an import changes only what was
//! changed outside since the export. Photos stay only as a link; embedded ones are dropped
//! (every change would stay in every device's history for good).

use std::collections::BTreeSet;

use hive_record::ical::fold;
use hive_record::write;
use hive_sync::doc::{DocStore, Edit, Replica, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal, Space};
use jiff::Timestamp;

use crate::SCHEMA_MAJOR;
use crate::address::Address;
use crate::directory::{Contact, Directory, Resolved};
use crate::doc::{CardValues, Link, read_contact};
use crate::error::{ContactError, check_line, check_text};
use crate::fields::{CardField, LINK_MANUAL, MANUAL_NOTE, VCARD_EMAIL, VCARD_EXTRA, manual};
use crate::key::IdKey;
use crate::write::{
    CardPatch, MAX_NOTE, Manual, NewPerson, card_edits, create_person, ensure_address,
};

/// Largest vCard text read in one call.
pub const MAX_VCARD_BYTES: usize = 1024 * 1024;
/// Most lines in one card.
pub const MAX_LINES: usize = 500;
/// Longest photo link kept.
pub const MAX_PHOTO_URI: usize = 2048;

/// What is wrong with a vCard text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VCardError {
    /// More than [`MAX_VCARD_BYTES`].
    #[error("the vCard text is too large")]
    TooLarge,
    /// A card with more lines than this crate reads (`MAX_LINES`).
    #[error("a card has too many lines")]
    TooManyLines,
    /// A content line that cannot be read (line number, 1-based, unfolded).
    #[error("line {0} is not a vCard content line")]
    BadLine(usize),
    /// A line outside `BEGIN:VCARD` … `END:VCARD`, or a nested card.
    #[error("line {0} is outside a card")]
    Outside(usize),
    /// `BEGIN:VCARD` without `END:VCARD`.
    #[error("a card has no END:VCARD")]
    NoEnd,
    /// No `VERSION`, or one this crate does not read (2.1).
    #[error("unsupported vCard version {0:?}")]
    Version(String),
    /// Control or format characters in a value.
    #[error("{0} contains control or format characters")]
    ControlCharacters(String),
    /// A value is too long.
    #[error("{0} is too long")]
    TooLong(String),
    /// `X-HIVE-HEADS` or `X-HIVE-EMAILS` that cannot be read.
    #[error("invalid X-HIVE-HEADS or X-HIVE-EMAILS")]
    Heads,
}

/// One `EMAIL` line of an import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VCardEmail {
    /// The address.
    pub address: Address,
    /// `X-HIVE-ID`: the address entry it was exported from.
    pub hive_id: Option<DocumentId>,
    /// Group, name and parameters without `X-HIVE-ID` (`item1.EMAIL;TYPE=work`).
    pub prefix: String,
}

/// One card as read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VCard {
    /// `VERSION` (3 or 4).
    pub version: u8,
    /// Our id, when `UID` is `urn:uuid:<id>`.
    pub id: Option<DocumentId>,
    /// `X-HIVE-HEADS`.
    pub heads: Vec<ChangeHash>,
    /// `X-HIVE-EMAILS`: the address entries the export held. The heads cover only the
    /// person, so this list is what tells an address removed outside from one merged in
    /// after the export.
    pub exported_emails: Option<Vec<DocumentId>>,
    /// `FN`, `N`, `ORG` (value text), `TITLE`.
    pub card: CardValues,
    /// `NOTE`.
    pub note: Option<String>,
    /// `EMAIL` lines.
    pub emails: Vec<VCardEmail>,
    /// Lines this version does not map, verbatim (unfolded).
    pub extra: Vec<String>,
    /// Embedded photos that were dropped.
    pub dropped_photos: usize,
}

struct ContentLine<'a> {
    group: Option<&'a str>,
    name: &'a str,
    params: Vec<(&'a str, Vec<String>)>,
    value: &'a str,
}

impl ContentLine<'_> {
    fn upper(&self) -> String {
        self.name.to_ascii_uppercase()
    }

    fn param(&self, name: &str) -> impl Iterator<Item = &str> {
        self.params
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
            .flat_map(|(_, v)| v.iter().map(String::as_str))
    }

    /// Group, name and parameters, without the ones named in `skip`.
    fn prefix(&self, skip: &str) -> String {
        let mut out = String::new();
        if let Some(g) = self.group {
            out.push_str(g);
            out.push('.');
        }
        out.push_str(self.name);
        for (n, values) in &self.params {
            if n.eq_ignore_ascii_case(skip) {
                continue;
            }
            out.push(';');
            out.push_str(n);
            if !values.is_empty() {
                out.push('=');
                let encoded: Vec<String> = values.iter().map(|v| param_value(v)).collect();
                out.push_str(&encoded.join(","));
            }
        }
        out
    }
}

/// A parameter value as written (RFC 6868 carets, quotes when needed).
fn param_value(v: &str) -> String {
    let mut s = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '^' => s.push_str("^^"),
            '\n' => s.push_str("^n"),
            '"' => s.push_str("^'"),
            c => s.push(c),
        }
    }
    if s.contains([';', ':', ',']) {
        format!("\"{s}\"")
    } else {
        s
    }
}

fn caret_decode(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '^' {
            match chars.peek() {
                Some('n' | 'N') => {
                    out.push('\n');
                    chars.next();
                }
                Some('^') => {
                    out.push('^');
                    chars.next();
                }
                Some('\'') => {
                    out.push('"');
                    chars.next();
                }
                _ => out.push('^'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn is_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

fn parse_line(raw: &str) -> Option<ContentLine<'_>> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (is_name_char(bytes[i]) || bytes[i] == b'.') {
        i += 1;
    }
    let full = &raw[..i];
    let (group, name) = match full.split_once('.') {
        Some((g, n)) if !g.is_empty() && !n.contains('.') => (Some(g), n),
        Some(_) => return None,
        None => (None, full),
    };
    if name.is_empty() {
        return None;
    }
    let mut params = Vec::new();
    while bytes.get(i) == Some(&b';') {
        i += 1;
        let start = i;
        while i < bytes.len() && is_name_char(bytes[i]) {
            i += 1;
        }
        let pname = &raw[start..i];
        if pname.is_empty() {
            return None;
        }
        let mut values = Vec::new();
        if bytes.get(i) == Some(&b'=') {
            i += 1;
            loop {
                if bytes.get(i) == Some(&b'"') {
                    let end = raw[i + 1..].find('"')? + i + 1;
                    values.push(caret_decode(&raw[i + 1..end]));
                    i = end + 1;
                } else {
                    let start = i;
                    while i < bytes.len() && !matches!(bytes[i], b';' | b':' | b',') {
                        i += 1;
                    }
                    values.push(caret_decode(&raw[start..i]));
                }
                if bytes.get(i) == Some(&b',') {
                    i += 1;
                } else {
                    break;
                }
            }
        }
        params.push((pname, values));
    }
    if bytes.get(i) != Some(&b':') {
        return None;
    }
    Some(ContentLine {
        group,
        name,
        params,
        value: &raw[i + 1..],
    })
}

/// Escape a text value (`\\`, `\,`, `\;`, `\n`).
#[must_use]
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// Undo [`escape`] (also `\N`, and unknown escapes keep the character).
#[must_use]
pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// A structured value (`N`, `ORG`) from its parts.
#[must_use]
pub fn structured(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|p| escape(p))
        .collect::<Vec<_>>()
        .join(";")
}

/// The parts of a structured value, unescaped.
#[must_use]
pub fn split_structured(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                cur.push('\\');
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            ';' => parts.push(unescape(&std::mem::take(&mut cur))),
            c => cur.push(c),
        }
    }
    parts.push(unescape(&cur));
    parts
}

fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for l in text.split('\n') {
        let l = l.strip_suffix('\r').unwrap_or(l);
        if let Some(rest) = l.strip_prefix([' ', '\t'])
            && let Some(last) = lines.last_mut()
        {
            last.push_str(rest);
            continue;
        }
        lines.push(l.to_owned());
    }
    lines
}

fn bad_text(field: &str, e: &ContactError) -> VCardError {
    match e {
        ContactError::TooLong(_) => VCardError::TooLong(field.to_owned()),
        _ => VCardError::ControlCharacters(field.to_owned()),
    }
}

/// Read every card of a vCard text (3.0 or 4.0).
///
/// # Errors
/// [`VCardError`]; nothing is returned for a text with an error.
pub fn parse_vcard(text: &str) -> Result<Vec<VCard>, VCardError> {
    if text.len() > MAX_VCARD_BYTES {
        return Err(VCardError::TooLarge);
    }
    let mut cards = Vec::new();
    let mut current: Option<Vec<(usize, String)>> = None;
    for (n, line) in unfold(text).into_iter().enumerate() {
        let number = n + 1;
        if line.trim().is_empty() {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if upper == "BEGIN:VCARD" {
            if current.is_some() {
                return Err(VCardError::Outside(number));
            }
            current = Some(Vec::new());
        } else if upper == "END:VCARD" {
            let lines = current.take().ok_or(VCardError::Outside(number))?;
            cards.push(read_card(&lines)?);
        } else {
            let lines = current.as_mut().ok_or(VCardError::Outside(number))?;
            if lines.len() >= MAX_LINES {
                return Err(VCardError::TooManyLines);
            }
            lines.push((number, line));
        }
    }
    if current.is_some() {
        return Err(VCardError::NoEnd);
    }
    Ok(cards)
}

fn read_card(lines: &[(usize, String)]) -> Result<VCard, VCardError> {
    let mut card = VCard {
        version: 0,
        id: None,
        heads: Vec::new(),
        exported_emails: None,
        card: CardValues::default(),
        note: None,
        emails: Vec::new(),
        extra: Vec::new(),
        dropped_photos: 0,
    };
    for (number, raw) in lines {
        let line = parse_line(raw).ok_or(VCardError::BadLine(*number))?;
        let name = line.upper();
        let text_line = |field: &str, v: &str, max: usize| {
            check_line("", v, max)
                .map(|()| v.to_owned())
                .map_err(|e| bad_text(field, &e))
        };
        match name.as_str() {
            "VERSION" => {
                card.version = match line.value.trim() {
                    "4.0" => 4,
                    "3.0" => 3,
                    other => return Err(VCardError::Version(other.to_owned())),
                };
            }
            "UID" => {
                card.id = line
                    .value
                    .strip_prefix("urn:uuid:")
                    .and_then(|u| u.parse().ok());
                if card.id.is_none() {
                    card.extra.push(text_line("UID", raw, 1000)?);
                }
            }
            "X-HIVE-HEADS" => card.heads = id_list(line.value)?,
            "X-HIVE-EMAILS" => card.exported_emails = Some(id_list(line.value)?),
            "FN" | "TITLE" => {
                let f = if name == "FN" {
                    CardField::Name
                } else {
                    CardField::Title
                };
                let v = unescape(line.value);
                *card.card.slot(f) = Some(text_line(&name, &v, f.max_len())?);
            }
            "N" | "ORG" => {
                let f = if name == "N" {
                    CardField::N
                } else {
                    CardField::Org
                };
                for part in split_structured(line.value) {
                    text_line(&name, &part, f.max_len())?;
                }
                *card.card.slot(f) = Some(text_line(&name, line.value, f.max_len())?);
            }
            "NOTE" => {
                let v = unescape(line.value);
                check_text("", &v, MAX_NOTE).map_err(|e| bad_text("NOTE", &e))?;
                card.note = Some(v);
            }
            "EMAIL" => match Address::parse(&unescape(line.value)) {
                Ok(address) => card.emails.push(VCardEmail {
                    address,
                    hive_id: line.param("X-HIVE-ID").next().and_then(|v| v.parse().ok()),
                    prefix: line.prefix("X-HIVE-ID"),
                }),
                Err(_) => card.extra.push(text_line("EMAIL", raw, 1000)?),
            },
            "PHOTO" => {
                if is_photo_link(&line) {
                    card.extra
                        .push(text_line("PHOTO", raw, MAX_PHOTO_URI + 200)?);
                } else {
                    card.dropped_photos += 1;
                }
            }
            _ => card.extra.push(text_line(&name, raw, 4000)?),
        }
    }
    if card.version == 0 {
        return Err(VCardError::Version(String::new()));
    }
    Ok(card)
}

/// A comma-separated list of change hashes or ids.
fn id_list<T: std::str::FromStr>(value: &str) -> Result<Vec<T>, VCardError> {
    value
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().map_err(|_| VCardError::Heads))
        .collect()
}

/// A photo kept: a web link of bounded length. Embedded data is not.
fn is_photo_link(line: &ContentLine<'_>) -> bool {
    let embedded = line.value.starts_with("data:")
        || line
            .param("ENCODING")
            .any(|e| e.eq_ignore_ascii_case("b") || e.eq_ignore_ascii_case("base64"));
    let is_web = line.value.starts_with("https://") || line.value.starts_with("http://");
    !embedded && is_web && line.value.len() <= MAX_PHOTO_URI
}

/// What the export of a contact contains, field by field (also used to compare an import).
struct Exported {
    name: String,
    n: Option<String>,
    org: Option<String>,
    title: Option<String>,
    note: String,
    extra: Vec<String>,
    emails: Vec<(DocumentId, String, String)>,
}

fn exported(directory: &Directory, c: &Contact) -> Exported {
    let prefix_of = |address: &str| {
        c.members
            .iter()
            .filter_map(|m| directory.doc(*m))
            .find_map(|d| d.vcard_email.get(address).cloned())
            .unwrap_or_else(|| "EMAIL".to_owned())
    };
    Exported {
        name: c.display_name(),
        n: c.n.as_ref().map(|s| s.value.clone()),
        org: c.org.as_ref().map(|s| s.value.clone()),
        title: c.title.as_ref().map(|s| s.value.clone()),
        note: c.note.clone(),
        extra: c.vcard_extra.clone(),
        emails: c
            .addresses
            .iter()
            .filter_map(|a| {
                a.ids
                    .first()
                    .map(|id| (*id, a.display.clone(), prefix_of(&a.address)))
            })
            .collect(),
    }
}

/// The contact of `id` as vCard 4.0.
///
/// # Errors
/// [`ContactError::NotFound`] for an unknown or trashed contact.
pub fn to_vcard(directory: &Directory, id: DocumentId) -> Result<String, ContactError> {
    let Resolved::Contact(c) = directory.resolve(id) else {
        return Err(ContactError::NotFound(id));
    };
    let e = exported(directory, c);
    let heads = directory
        .doc(c.id)
        .map(|d| {
            d.heads
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    let mut lines = vec![
        "BEGIN:VCARD".to_owned(),
        "VERSION:4.0".to_owned(),
        format!("UID:urn:uuid:{}", c.id),
        format!("FN:{}", escape(&e.name)),
    ];
    if let Some(n) = &e.n {
        lines.push(format!("N:{n}"));
    }
    if let Some(org) = &e.org {
        lines.push(format!("ORG:{org}"));
    }
    if let Some(title) = &e.title {
        lines.push(format!("TITLE:{}", escape(title)));
    }
    for (id, display, prefix) in &e.emails {
        lines.push(format!("{prefix};X-HIVE-ID={id}:{}", escape(display)));
    }
    if !e.note.is_empty() {
        lines.push(format!("NOTE:{}", escape(&e.note)));
    }
    lines.extend(e.extra.iter().cloned());
    let ids: Vec<String> = e.emails.iter().map(|(id, _, _)| id.to_string()).collect();
    lines.push(format!("X-HIVE-EMAILS:{}", ids.join(",")));
    lines.push(format!("X-HIVE-HEADS:{heads}"));
    lines.push("END:VCARD".to_owned());
    Ok(lines.iter().map(|l| fold(l)).collect())
}

/// What [`apply_vcard`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VCardReport {
    /// The contact (root) the card went into.
    pub contact: Option<DocumentId>,
    /// It was created.
    pub created: bool,
    /// Fields changed by the import.
    pub changed: Vec<&'static str>,
    /// Addresses linked.
    pub linked: usize,
    /// Addresses split off (removed outside since the export).
    pub split: usize,
}

fn differs(a: Option<&str>, b: Option<&str>) -> bool {
    a.filter(|s| !s.is_empty()) != b.filter(|s| !s.is_empty())
}

/// Apply one imported card. A card exported from this directory (`UID` and `X-HIVE-HEADS`)
/// changes only the fields that differ from the export; anything else becomes a new person.
/// Values from an import count as typed by hand.
///
/// # Errors
/// [`ContactError::ReadOnly`], sync errors.
#[expect(
    clippy::too_many_arguments,
    reason = "every argument is a separate input of the import"
)]
#[expect(clippy::too_many_lines, reason = "one pass over the fields of a card")]
pub fn apply_vcard<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    directory: &Directory,
    space: &Space,
    key: &IdKey,
    vcard: &VCard,
    new_id: &mut dyn FnMut() -> DocumentId,
    is_purged: &dyn Fn(DocumentId) -> bool,
    at: Timestamp,
) -> Result<VCardReport, ContactError> {
    let mut report = VCardReport::default();
    let target = vcard.id.and_then(|id| match directory.resolve(id) {
        Resolved::Contact(c) => Some(c),
        _ => None,
    });
    let Some(current) = target else {
        let id = new_id();
        let patch = CardPatch {
            name: vcard.card.name.clone().map(Manual::Set),
            n: vcard.card.n.clone().map(Manual::Set),
            org: vcard.card.org.clone().map(Manual::Set),
            title: vcard.card.title.clone().map(Manual::Set),
        };
        create_person(
            replica,
            &NewPerson {
                id,
                space: space.clone(),
                card: patch,
                note: vcard.note.clone().unwrap_or_default(),
            },
            at,
        )?;
        let mut edits = Vec::new();
        if !vcard.extra.is_empty() {
            edits.push(Edit::set(VCARD_EXTRA, Value::Str(vcard.extra.join("\n"))));
        }
        for e in &vcard.emails {
            if e.prefix != "EMAIL" {
                edits.push(email_prefix(e));
            }
        }
        write(replica, id, edits, at, SCHEMA_MAJOR)?;
        for e in &vcard.emails {
            let (addr, _) = ensure_address(replica, space, key, &e.address, is_purged, at)?;
            link(replica, addr, id, at)?;
            report.linked += 1;
        }
        report.contact = Some(id);
        report.created = true;
        return Ok(report);
    };
    let root = current.id;
    let base_dir;
    let base = if vcard.heads.is_empty() {
        exported(directory, current)
    } else {
        let past = replica
            .view_at(root, &vcard.heads)
            .ok()
            .and_then(|v| read_contact(&v).ok());
        match past {
            Some(past) => {
                base_dir = Directory::new(directory.docs().map(|d| {
                    if d.id == root {
                        past.clone()
                    } else {
                        d.clone()
                    }
                }));
                match base_dir.resolve(root) {
                    Resolved::Contact(c) => exported(&base_dir, c),
                    _ => exported(directory, current),
                }
            }
            None => exported(directory, current),
        }
    };
    let mut patch = CardPatch::default();
    let imported = |f: CardField| vcard.card.get(f);
    let set = |v: Option<&str>| {
        Some(match v.filter(|s| !s.is_empty()) {
            Some(s) => Manual::Set(s.to_owned()),
            None => Manual::Empty,
        })
    };
    if differs(imported(CardField::Name), Some(&base.name)) {
        patch.name = set(imported(CardField::Name));
        report.changed.push("FN");
    }
    if differs(imported(CardField::N), base.n.as_deref()) {
        patch.n = set(imported(CardField::N));
        report.changed.push("N");
    }
    if differs(imported(CardField::Org), base.org.as_deref()) {
        patch.org = set(imported(CardField::Org));
        report.changed.push("ORG");
    }
    if differs(imported(CardField::Title), base.title.as_deref()) {
        patch.title = set(imported(CardField::Title));
        report.changed.push("TITLE");
    }
    let mut edits = card_edits(&patch, manual)?;
    let note = vcard.note.clone().unwrap_or_default();
    if note != base.note {
        edits.push(Edit::text(MANUAL_NOTE, note));
        report.changed.push("NOTE");
    }
    if vcard.extra != base.extra {
        let v = if vcard.extra.is_empty() {
            Value::Null
        } else {
            Value::Str(vcard.extra.join("\n"))
        };
        edits.push(Edit::set(VCARD_EXTRA, v));
        report.changed.push("extra");
    }
    // The past view covers the person only; its members are today's. Without the list in
    // the file an address merged in after the export would count as removed outside.
    let exported_ids: BTreeSet<DocumentId> = match &vcard.exported_emails {
        Some(ids) => ids.iter().copied().collect(),
        None => base.emails.iter().map(|(id, _, _)| *id).collect(),
    };
    let imported_ids: BTreeSet<DocumentId> =
        vcard.emails.iter().filter_map(|e| e.hive_id).collect();
    for e in &vcard.emails {
        let known = e.hive_id.is_some_and(|id| exported_ids.contains(&id))
            || current
                .addresses
                .iter()
                .any(|a| a.address == e.address.canonical());
        let prefix_now = base
            .emails
            .iter()
            .find(|(id, _, _)| Some(*id) == e.hive_id)
            .map(|(_, _, p)| p.as_str());
        if prefix_now != Some(e.prefix.as_str()) && e.prefix != "EMAIL" {
            edits.push(email_prefix(e));
        }
        if !known {
            let (addr, _) = ensure_address(replica, space, key, &e.address, is_purged, at)?;
            link(replica, addr, root, at)?;
            report.linked += 1;
        }
    }
    for gone in exported_ids.difference(&imported_ids) {
        if current.members.contains(gone) {
            for id in directory.same_address(*gone)? {
                write(
                    replica,
                    id,
                    vec![Edit::set(LINK_MANUAL, Link::Cleared.value())],
                    at,
                    SCHEMA_MAJOR,
                )?;
            }
            report.split += 1;
        }
    }
    write(replica, root, edits, at, SCHEMA_MAJOR)?;
    report.contact = Some(root);
    Ok(report)
}

fn email_prefix(e: &VCardEmail) -> Edit {
    Edit::set(
        format!("{VCARD_EMAIL}{}", e.address.canonical()),
        Value::Str(e.prefix.clone()),
    )
}

fn link<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    member: DocumentId,
    into: DocumentId,
    at: Timestamp,
) -> Result<(), ContactError> {
    if member != into {
        write(
            replica,
            member,
            vec![Edit::set(LINK_MANUAL, Link::To(into).value())],
            at,
            SCHEMA_MAJOR,
        )?;
    }
    Ok(())
}
