//! Shared test helpers: two offline devices ("desk", "phone") over a sealed in-memory relay,
//! like hive-tasks' tests.

#![allow(dead_code, reason = "each test file uses a different part")]
#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

use hive_calendar::{
    CalendarColor, Event, EventEnd, Frequency, NewCalendar, NewEvent, RecurrenceRule, TimeValue,
    Window, create_calendar, create_event, load_event,
};
use hive_sync::doc::{Actor, DocChange, MemoryStore, Replica};
use hive_sync::envelope::{
    BundleId, BundleLimits, DeviceId, DocumentId, MemoryRelay, Relay, Remote, Seal, SealError,
    Space,
};
use jiff::Timestamp;
use jiff::civil::{DateTime, date};
use jiff::tz::{TimeZone, TimeZoneDatabase};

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

pub fn space() -> Space {
    Space::Personal(Remote::primary("hive.example".parse().unwrap()))
}

pub fn id(n: u8) -> DocumentId {
    DocumentId::new(at(i64::from(n)), [n; 10])
}

pub fn device(actor: u8) -> Device {
    Replica::new(MemoryStore::new(), XorSeal).with_actor(space(), Actor([actor; 16]))
}

pub const EVENT: u8 = 1;
pub const PRIVATE: u8 = 2;
pub const WORK: u8 = 3;

pub fn zones() -> TimeZoneDatabase {
    TimeZoneDatabase::bundled()
}

pub fn berlin() -> TimeZone {
    zones().get("Europe/Berlin").unwrap()
}

pub fn zoned(dt: DateTime) -> TimeValue {
    TimeValue::Zoned {
        local: dt,
        tzid: "Europe/Berlin".into(),
    }
}

pub fn utc(s: &str) -> Timestamp {
    s.parse().unwrap()
}

/// `[from, to)` given as UTC text.
pub fn window(from: &str, to: &str) -> Window {
    Window {
        from: utc(from),
        to: utc(to),
    }
}

pub fn calendar(n: u8, name: &str) -> NewCalendar {
    NewCalendar {
        id: id(n),
        space: space(),
        name: name.into(),
        color: CalendarColor([0x33, 0x66, 0x99]),
        sort_key: name.into(),
    }
}

/// "Jour fixe": every Tuesday 09:00–10:00 Europe/Berlin from 16.03.2027, in "privat",
/// description "Agenda.".
pub fn jour_fixe() -> NewEvent {
    NewEvent {
        id: id(EVENT),
        space: space(),
        calendar_id: id(PRIVATE),
        title: "Jour fixe".into(),
        description: "Agenda.".into(),
        location: "Büro".into(),
        start: zoned(date(2027, 3, 16).at(9, 0, 0, 0)),
        end: EventEnd::At(zoned(date(2027, 3, 16).at(10, 0, 0, 0))),
        rule: Some(RecurrenceRule::new(Frequency::Weekly)),
    }
}

pub struct Pair {
    pub desk: Device,
    pub phone: Device,
    pub relay: MemoryRelay,
    round: u8,
}

impl Pair {
    /// Calendars "privat" and "arbeit" and the "Jour fixe" series, known to both devices.
    pub fn new() -> Self {
        let mut desk = device(0xaa);
        create_calendar(&mut desk, &calendar(PRIVATE, "privat"), at(1)).unwrap();
        create_calendar(&mut desk, &calendar(WORK, "arbeit"), at(1)).unwrap();
        create_event(&mut desk, &jour_fixe(), at(2)).unwrap();
        let mut pair = Self {
            desk,
            phone: device(0xbb),
            relay: MemoryRelay::new(),
            round: 0,
        };
        pair.sync();
        pair
    }

    fn push(&mut self, desk: bool) {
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

    fn pull(&mut self, desk: bool) -> Vec<DocChange> {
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

    /// Both devices show the same event; returns it.
    pub fn same_event(&self) -> Event {
        let a = load_event(&self.desk, id(EVENT)).unwrap();
        let b = load_event(&self.phone, id(EVENT)).unwrap();
        assert_eq!(a, b, "desk and phone must show the same event");
        a
    }
}
