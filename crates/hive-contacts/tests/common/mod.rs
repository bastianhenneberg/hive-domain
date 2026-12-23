//! Shared test helpers: two offline devices ("desk", "phone") over a sealed in-memory relay,
//! like the tests of hive-tasks and hive-calendar.

#![allow(dead_code, reason = "each test file uses a different part")]
#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

use hive_contacts::{
    AccountKey, Address, ContactDoc, Direction, Directory, IdKey, Observation, Resolved, Tag,
    account_key, load_contact, observe,
};
use hive_sync::doc::{Actor, DocChange, DocStore, MemoryStore, Replica};
use hive_sync::envelope::{
    BundleId, BundleLimits, DeviceId, DocumentId, MemoryRelay, Relay, Remote, Seal, SealError,
    Space,
};
use jiff::Timestamp;

pub type Device = Replica<MemoryStore, XorSeal>;

#[derive(Clone, Copy)]
pub struct XorSeal;

impl Seal for XorSeal {
    fn seal(&self, _space: &Space, plain: &[u8]) -> Vec<u8> {
        plain.iter().map(|b| b ^ 0x5a).collect()
    }
    fn open(&self, _space: &Space, sealed: &[u8]) -> Result<Vec<u8>, SealError> {
        Ok(sealed.iter().map(|b| b ^ 0x5a).collect())
    }
}

pub fn at(s: i64) -> Timestamp {
    Timestamp::from_second(1_766_000_000 + s).unwrap()
}

pub fn day(d: i64) -> Timestamp {
    at(d * 86_400)
}

pub fn space() -> Space {
    Space::Personal(Remote::primary("hive.example".parse().unwrap()))
}

pub fn id(n: u8) -> DocumentId {
    DocumentId::new(at(i64::from(n)), [n; 10])
}

pub fn key() -> IdKey {
    IdKey([7; 32])
}

pub fn other_key() -> IdKey {
    IdKey([9; 32])
}

pub fn addr(s: &str) -> Address {
    Address::parse(s).unwrap()
}

pub fn tag(s: &str) -> Tag {
    Tag::new(s).unwrap()
}

/// The account key of the own mailbox `ich@example.net` (or another).
pub fn account(own: &str) -> AccountKey {
    account_key(&key(), &addr(own))
}

pub fn never(_: DocumentId) -> bool {
    false
}

pub fn device(actor: u8) -> Device {
    Replica::new(MemoryStore::new(), XorSeal).with_actor(space(), Actor([actor; 16]))
}

/// One mail with `address` seen on `device` in the mailbox `own`.
pub fn mail(
    replica: &mut Device,
    address: &str,
    name: Option<&str>,
    direction: Direction,
    own: &str,
    device: &str,
    when: Timestamp,
) -> DocumentId {
    let o = Observation {
        address: addr(address),
        name: name.map(str::to_owned),
        direction,
        account: account(own),
        device: tag(device),
        at: when,
    };
    observe(replica, &space(), &key(), &o, &never, when)
        .unwrap()
        .id
}

pub fn docs(replica: &Device) -> Vec<ContactDoc> {
    replica
        .store()
        .documents(&space())
        .unwrap()
        .into_iter()
        .map(|id| load_contact(replica, id).unwrap())
        .collect()
}

pub fn directory(replica: &Device) -> Directory {
    Directory::new(docs(replica))
}

pub fn contact_of(dir: &Directory, id: DocumentId) -> hive_contacts::Contact {
    match dir.resolve(id) {
        Resolved::Contact(c) => c.clone(),
        other => panic!("{id} does not resolve to a contact: {other:?}"),
    }
}

pub struct Pair {
    pub desk: Device,
    pub phone: Device,
    pub relay: MemoryRelay,
    round: u8,
}

impl Pair {
    pub fn new() -> Self {
        Self {
            desk: device(0xaa),
            phone: device(0xbb),
            relay: MemoryRelay::new(),
            round: 0,
        }
    }

    pub fn push(&mut self, desk: bool) {
        let (d, name) = if desk {
            (&mut self.desk, "desk")
        } else {
            (&mut self.phone, "phone")
        };
        self.round += 1;
        while let Some(b) = d
            .next_bundle(
                &space(),
                &BundleLimits::default(),
                BundleId::new(at(900), [self.round; 10]),
            )
            .unwrap()
        {
            let receipt =
                Relay::accept(&mut self.relay, &DeviceId(name.into()), &b, at(901)).unwrap();
            d.acknowledge(&receipt).unwrap();
        }
    }

    pub fn pull(&mut self, desk: bool) -> Vec<DocChange> {
        let d = if desk {
            &mut self.desk
        } else {
            &mut self.phone
        };
        let mut out = Vec::new();
        loop {
            let pulled =
                Relay::since(&self.relay, &space(), d.cursor(&space()).unwrap(), 2).unwrap();
            out.extend(d.apply(&pulled, at(902)).unwrap().documents);
            if !pulled.more {
                return out;
            }
        }
    }

    /// Both come online: send, then fetch.
    pub fn sync(&mut self) {
        self.push(true);
        self.push(false);
        self.pull(true);
        self.pull(false);
    }

    /// Both devices hold the same documents; returns the directory.
    pub fn same(&self) -> Directory {
        let a = docs(&self.desk);
        let b = docs(&self.phone);
        assert_eq!(a, b, "desk and phone must hold the same documents");
        Directory::new(a)
    }
}

/// The account key of `own` under the other key (a device that worked alone first).
pub fn account_key_other(own: &str) -> AccountKey {
    account_key(&other_key(), &addr(own))
}
