//! Contacts under another id key, when the records of a device join a space.

use std::collections::{BTreeMap, BTreeSet};

use hive_sync::doc::{DocView, Edit, Rekey, RekeyError, Value};
use hive_sync::envelope::DocumentId;

use crate::address::Address;
use crate::doc::{ContactDoc, Link, read_contact};
use crate::error::ContactError;
use crate::fields::{ADDRESS, KIND_CONTACT, LINK_MANUAL, LINK_PHONEBOOK, OBS, obs};
use crate::key::{IdKey, account_key, live_address_id};

/// The contacts' part in [`Replica::adopt_local`](hive_sync::doc::Replica::adopt_local). Three
/// things hang on the id key and are derived again with the key of the space: the ids of address
/// entries, the links that name them, and the account keys of observations (otherwise the
/// same mailbox would count twice next to a device of the space).
///
/// The first device brings its own key into the space: then both keys are equal and nothing
/// changes.
pub struct ContactRekey<'a> {
    space: &'a IdKey,
    accounts: BTreeMap<String, String>,
    is_purged: &'a dyn Fn(DocumentId) -> bool,
}

impl std::fmt::Debug for ContactRekey<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContactRekey")
            .field("accounts", &self.accounts.len())
            .finish_non_exhaustive()
    }
}

impl<'a> ContactRekey<'a> {
    /// From the key of this device (`local`) to the key of the `space`. `mailboxes` are the own
    /// addresses that ever observed mail here: an account key cannot be turned back into an
    /// address, so observations of a mailbox missing here keep their old key
    /// ([`ContactRekey::unknown_accounts`] finds them). `is_purged` as in [`crate::observe`].
    #[must_use]
    pub fn new(
        local: &IdKey,
        space: &'a IdKey,
        mailboxes: &[Address],
        is_purged: &'a dyn Fn(DocumentId) -> bool,
    ) -> Self {
        let key = |k, m| account_key(k, m).as_str().to_owned();
        Self {
            space,
            accounts: mailboxes
                .iter()
                .map(|m| (key(local, m), key(space, m)))
                .collect(),
            is_purged,
        }
    }

    /// Account keys in `docs` that belong to none of the given mailboxes.
    #[must_use]
    pub fn unknown_accounts(&self, docs: &[ContactDoc]) -> BTreeSet<String> {
        docs.iter()
            .flat_map(|d| &d.observed)
            .map(|o| &o.account)
            .filter(|a| !self.accounts.contains_key(*a))
            .cloned()
            .collect()
    }
}

fn read(view: &DocView) -> Result<ContactDoc, RekeyError> {
    read_contact(view).map_err(RekeyError::new)
}

impl Rekey for ContactRekey<'_> {
    fn kinds(&self) -> &[&str] {
        &[KIND_CONTACT]
    }

    fn new_id(&self, view: &DocView) -> Result<Option<DocumentId>, RekeyError> {
        let Some(address) = view.value(ADDRESS) else {
            return Ok(None);
        };
        let address = Address::parse(address.as_str().unwrap_or_default())
            .map_err(|e| RekeyError::new(ContactError::from(e)))?;
        live_address_id(self.space, &address, self.is_purged)
            .map(Some)
            .ok_or_else(|| RekeyError::new(ContactError::NoFreeId))
    }

    fn rewrite(
        &self,
        view: &DocView,
        moved: &BTreeMap<DocumentId, DocumentId>,
    ) -> Result<Vec<Edit>, RekeyError> {
        let doc = read(view)?;
        let mut edits = Vec::new();
        let mut follow = |field: &str, target: Option<DocumentId>| {
            if let Some(new) = target.and_then(|t| moved.get(&t)) {
                edits.push(Edit::set(field, Link::To(*new).value()));
            }
        };
        follow(
            LINK_MANUAL,
            match doc.link_manual {
                Link::To(id) => Some(id),
                Link::Unset | Link::Cleared => None,
            },
        );
        follow(LINK_PHONEBOOK, doc.link_phonebook);
        for field in view.fields() {
            let parts: Vec<&str> = field.split('/').collect();
            let [OBS, account, device, part] = parts.as_slice() else {
                continue;
            };
            let Some(new) = self.accounts.get(*account).filter(|n| n != account) else {
                continue;
            };
            // Nothing to move, or a value only a newer app understands: it stays where it is.
            if let Some(value) = view
                .value(&field)
                .filter(|v| !matches!(v, Value::Null | Value::Unsupported))
            {
                edits.push(Edit::set(obs(new, device, part), value));
                edits.push(Edit::set(field.clone(), Value::Null));
            }
        }
        if !edits.is_empty() && doc.read_only() {
            return Err(RekeyError::new(ContactError::ReadOnly(doc.id, doc.schema)));
        }
        Ok(edits)
    }
}
