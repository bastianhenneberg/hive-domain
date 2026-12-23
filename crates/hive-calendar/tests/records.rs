//! hive-calendar: calendars, schema rules, conflict hints, input checks and the format guard.

#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

mod common;

use std::path::PathBuf;

use common::{
    EVENT, PRIVATE, Pair, WORK, XorSeal, at, berlin, calendar, device, id, jour_fixe, space,
    window, zoned, zones,
};
use hive_calendar::{
    Attendee, CalendarColor, CalendarError, CalendarPatch, EventEnd, EventPatch, HintField,
    NewEvent, OccurrenceKey, OccurrencePatch, RuleError, TimeValue, apply_ics, cancel_occurrence,
    conflict_hints, create_calendar, create_event, delete_calendar, delete_event, expand,
    load_calendar, load_event, parse_ics, restore_calendar, restore_event, set_attendee, to_ics,
    update_calendar, update_event, update_occurrence,
};
use hive_sync::doc::{Actor, Edit, MemoryStore, Replica, Value};
use hive_sync::envelope::{Seal, Space};
use jiff::civil::date;

fn key(s: &str) -> OccurrenceKey {
    s.parse().unwrap()
}

#[test]
fn old_app_keeps_new_field() {
    let mut d = device(1);
    create_event(&mut d, &jour_fixe(), at(1)).unwrap();
    // A newer app writes fields this version does not know, also inside an exception.
    d.edit(
        id(EVENT),
        &[
            Edit::set("priority", Value::Int(3)),
            Edit::set("override/20270323T090000/mood", Value::Str("gut".into())),
            Edit::set("all_hands", Value::Bool(true)),
            Edit::text("agenda_notes", "Punkt 1"),
        ],
        at(2),
    )
    .unwrap();
    let rename = EventPatch {
        title: Some("Neu".into()),
        ..EventPatch::default()
    };
    update_event(&mut d, id(EVENT), &rename, at(3)).unwrap();
    delete_event(&mut d, id(EVENT), "bastian", at(4)).unwrap();
    restore_event(&mut d, id(EVENT), at(5)).unwrap();
    let e = load_event(&d, id(EVENT)).unwrap();
    let ics = to_ics(&e);
    apply_ics(
        &mut d,
        &parse_ics(&ics).unwrap()[0],
        &space(),
        id(PRIVATE),
        at(6),
    )
    .unwrap();
    let e = load_event(&d, id(EVENT)).unwrap();
    let expected = [
        ("agenda_notes", Value::Str("Punkt 1".into())),
        ("all_hands", Value::Bool(true)),
        ("override/20270323T090000/mood", Value::Str("gut".into())),
        ("priority", Value::Int(3)),
    ];
    let got: Vec<(&str, Value)> = e
        .extra
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    assert_eq!(got, expected);
    assert!(
        e.overrides.is_empty(),
        "an unknown exception field is not an exception"
    );
    let view = d.view(id(EVENT)).unwrap();
    assert!(view.is_text("agenda_notes"), "text stays text");
    // Another device that only knows the iCalendar text keeps them too.
    let mut other = device(2);
    apply_ics(
        &mut other,
        &parse_ics(&ics).unwrap()[0],
        &space(),
        id(PRIVATE),
        at(7),
    )
    .unwrap();
    let copy = load_event(&other, id(EVENT)).unwrap();
    assert_eq!(
        copy.extra.keys().collect::<Vec<_>>(),
        e.extra.keys().collect::<Vec<_>>()
    );
}

#[test]
fn higher_schema_major_is_read_only() {
    let mut d = device(1);
    d.create(
        &space(),
        "event",
        2,
        id(EVENT),
        &[
            Edit::set("title", Value::Str("Aus der Zukunft".into())),
            Edit::set(
                "start",
                Value::Str("2027-03-16T09:00:00[Europe/Berlin]".into()),
            ),
        ],
        at(1),
    )
    .unwrap();
    let e = load_event(&d, id(EVENT)).unwrap();
    assert!(e.read_only());
    assert_eq!(e.title, "Aus der Zukunft");
    let rename = EventPatch {
        title: Some("x".into()),
        ..EventPatch::default()
    };
    assert!(matches!(
        update_event(&mut d, id(EVENT), &rename, at(2)),
        Err(CalendarError::ReadOnly(_, 2))
    ));
    assert!(matches!(
        cancel_occurrence(&mut d, id(EVENT), &key("20270323T090000"), at(2)),
        Err(CalendarError::ReadOnly(_, 2))
    ));
}

#[test]
fn calendar_is_own_document_with_color_and_trash() {
    let mut d = device(1);
    create_calendar(&mut d, &calendar(WORK, "arbeit"), at(1)).unwrap();
    let patch = CalendarPatch {
        name: Some("Arbeit".into()),
        color: Some("#ff8800".parse().unwrap()),
        ..CalendarPatch::default()
    };
    update_calendar(&mut d, id(WORK), &patch, at(2)).unwrap();
    let c = load_calendar(&d, id(WORK)).unwrap();
    assert_eq!(c.name, "Arbeit");
    assert_eq!(c.color, Some(CalendarColor([0xff, 0x88, 0x00])));
    assert_eq!(c.color.unwrap().to_string(), "#FF8800");
    for bad in ["ff8800", "#ff880", "#gg8800", "#ff88000"] {
        assert!(bad.parse::<CalendarColor>().is_err(), "{bad}");
    }
    delete_calendar(&mut d, id(WORK), "bastian", at(3)).unwrap();
    assert_eq!(load_calendar(&d, id(WORK)).unwrap().deleted_at, Some(at(3)));
    restore_calendar(&mut d, id(WORK), at(4)).unwrap();
    assert_eq!(load_calendar(&d, id(WORK)).unwrap().deleted_at, None);
    // An event is not a calendar and the other way round.
    create_event(&mut d, &jour_fixe(), at(5)).unwrap();
    assert!(matches!(
        load_calendar(&d, id(EVENT)),
        Err(CalendarError::WrongKind(_, _))
    ));
    assert!(matches!(
        load_event(&d, id(WORK)),
        Err(CalendarError::WrongKind(_, _))
    ));
}

#[test]
fn conflict_hints_only_title_start_end() {
    let mut p = Pair::new();
    let loc = |l: &str| EventPatch {
        location: Some(l.into()),
        ..EventPatch::default()
    };
    update_event(&mut p.desk, id(EVENT), &loc("Raum A"), at(10)).unwrap();
    update_event(&mut p.phone, id(EVENT), &loc("Raum B"), at(11)).unwrap();
    p.sync();
    assert!(
        conflict_hints(&p.desk, id(EVENT)).unwrap().is_empty(),
        "location is silent"
    );
    let k = key("20270323T090000");
    let start = |h: i8| OccurrencePatch {
        start: Some(zoned(date(2027, 3, 23).at(h, 0, 0, 0))),
        ..OccurrencePatch::default()
    };
    update_occurrence(&mut p.desk, id(EVENT), &k, &start(11), at(12)).unwrap();
    update_occurrence(&mut p.phone, id(EVENT), &k, &start(12), at(13)).unwrap();
    let title = |t: &str| EventPatch {
        title: Some(t.into()),
        ..EventPatch::default()
    };
    update_event(&mut p.desk, id(EVENT), &title("A"), at(14)).unwrap();
    update_event(&mut p.phone, id(EVENT), &title("B"), at(15)).unwrap();
    p.sync();
    let hints = conflict_hints(&p.phone, id(EVENT)).unwrap();
    let got: Vec<(HintField, Option<OccurrenceKey>)> = hints
        .iter()
        .map(|h| (h.field, h.occurrence.clone()))
        .collect();
    assert_eq!(got, [(HintField::Title, None), (HintField::Start, Some(k))]);
}

#[test]
fn invalid_input_rejected() {
    let mut d = device(1);
    let with = |f: &dyn Fn(&mut NewEvent)| {
        let mut e = jour_fixe();
        f(&mut e);
        e
    };
    let cases: Vec<(NewEvent, &str)> = vec![
        (
            with(&|e| e.end = EventEnd::At(zoned(date(2027, 3, 16).at(8, 0, 0, 0)))),
            "EndBeforeStart",
        ),
        (
            with(&|e| {
                e.start = TimeValue::Date(date(2027, 3, 16));
                e.end = EventEnd::At(TimeValue::Date(date(2027, 3, 16)));
            }),
            "EndBeforeStart",
        ),
        (
            with(&|e| e.start = TimeValue::Date(date(2027, 3, 16))),
            "MixedDayAndTime",
        ),
        (
            with(&|e| e.title = "a\u{0}b".into()),
            "ControlCharacters(\"title\")",
        ),
        (
            with(&|e| e.title = "a\u{202e}b".into()),
            "ControlCharacters(\"title\")",
        ),
        (with(&|e| e.title = "x".repeat(501)), "TooLong(\"title\")"),
        (
            with(&|e| e.location = "\u{200b}".into()),
            "ControlCharacters(\"location\")",
        ),
        (
            with(&|e| e.description = "ok\nok\u{7}".into()),
            "ControlCharacters(\"description\")",
        ),
        (
            with(&|e| {
                e.start = TimeValue::Zoned {
                    local: date(2027, 3, 16).at(9, 0, 0, 0),
                    tzid: String::new(),
                };
            }),
            "Time(InvalidTzid)",
        ),
    ];
    for (e, expected) in cases {
        let err = create_event(&mut d, &e, at(1)).unwrap_err();
        assert_eq!(format!("{err:?}"), expected);
    }
    // Line breaks in a description are fine.
    create_event(&mut d, &with(&|e| e.description = "a\nb\tc".into()), at(1)).unwrap();
    let mut bad_name = calendar(WORK, "ar\u{200b}beit");
    assert!(matches!(
        create_calendar(&mut d, &bad_name, at(1)),
        Err(CalendarError::ControlCharacters("name"))
    ));
    bad_name.name = "arbeit".into();
    create_calendar(&mut d, &bad_name, at(1)).unwrap();
    assert!(matches!(
        Attendee::new("kein-at", None),
        Err(CalendarError::InvalidAddress)
    ));
    assert!(matches!(
        Attendee::new("a@b.de", Some("Anna \"A\"")),
        Err(CalendarError::ControlCharacters(_))
    ));
    assert_eq!(
        "FREQ=SOMETIMES".parse::<hive_calendar::RecurrenceRule>(),
        Err(RuleError::Frequency)
    );
    assert_eq!(
        "FREQ=DAILY;COUNT=2;UNTIL=20270101".parse::<hive_calendar::RecurrenceRule>(),
        Err(RuleError::CountAndUntil)
    );
    assert!(matches!(
        "FREQ=MONTHLY;BYMONTHDAY=32".parse::<hive_calendar::RecurrenceRule>(),
        Err(RuleError::Part(_))
    ));
    assert!(matches!(
        "20270230".parse::<OccurrenceKey>(),
        Err(hive_calendar::KeyError)
    ));
}

// ---- format guard ------------------------------------------------------------------------

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/schema-1")
}

/// Writes the frozen event and calendar. Run once on purpose:
/// `cargo test -p hive-calendar --test records -- --ignored write_fixtures`.
#[test]
#[ignore = "writes the frozen fixtures; run only when adding a new sample"]
fn write_fixtures() {
    let mut p = Pair::new();
    let anna = Attendee::new("anna@example.org", Some("Anna")).unwrap();
    set_attendee(&mut p.desk, id(EVENT), &anna, at(10)).unwrap();
    cancel_occurrence(&mut p.desk, id(EVENT), &key("20270406T090000"), at(11)).unwrap();
    let moved = OccurrencePatch {
        start: Some(zoned(date(2027, 3, 23).at(11, 0, 0, 0))),
        end: Some(zoned(date(2027, 3, 23).at(12, 0, 0, 0))),
        title: Some("Jour fixe 🐝".into()),
        ..OccurrencePatch::default()
    };
    update_occurrence(
        &mut p.phone,
        id(EVENT),
        &key("20270323T090000"),
        &moved,
        at(12),
    )
    .unwrap();
    let t = |s: &str| EventPatch {
        title: Some(s.into()),
        ..EventPatch::default()
    };
    update_event(&mut p.desk, id(EVENT), &t("Jour fixe (Desktop)"), at(13)).unwrap();
    update_event(&mut p.phone, id(EVENT), &t("Jour fixe (Handy)"), at(14)).unwrap();
    p.sync();
    let dir = fixture_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for (name, doc) in [("event.bin", EVENT), ("calendar.bin", PRIVATE)] {
        let bytes = XorSeal
            .open(&space(), &p.desk.snapshot(id(doc)).unwrap())
            .unwrap();
        std::fs::write(dir.join(name), bytes).unwrap();
    }
}

fn load_fixture(name: &str, doc: u8) -> common::Device {
    let bytes = std::fs::read(fixture_dir().join(name)).unwrap();
    let mut reader = device(0xcc);
    reader
        .apply_snapshot(&space(), id(doc), &XorSeal.seal(&space(), &bytes))
        .unwrap()
        .unwrap();
    reader
}

#[test]
fn format_guard_event_fixture() {
    let reader = load_fixture("event.bin", EVENT);
    let e = load_event(&reader, id(EVENT)).unwrap();
    assert_eq!(e.schema, 1);
    assert_eq!(e.calendar_id, Some(id(PRIVATE)));
    assert_eq!(e.start, Some(zoned(date(2027, 3, 16).at(9, 0, 0, 0))));
    assert_eq!(
        e.end,
        EventEnd::At(zoned(date(2027, 3, 16).at(10, 0, 0, 0)))
    );
    assert_eq!(e.rule_text.as_deref(), Some("FREQ=WEEKLY"));
    assert_eq!(e.description, "Agenda.");
    assert_eq!(e.location, "Büro");
    assert_eq!(
        e.exdates
            .iter()
            .map(OccurrenceKey::as_str)
            .collect::<Vec<_>>(),
        ["20270406T090000"]
    );
    assert_eq!(
        e.attendees["anna@example.org"].name.as_deref(),
        Some("Anna")
    );
    assert_eq!(e.created_at, Some(at(2)));
    assert_eq!(e.extra, std::collections::BTreeMap::new());
    let x = expand(
        &[e],
        window("2027-03-15T00:00:00Z", "2027-04-14T00:00:00Z"),
        &berlin(),
        &zones(),
        10,
    );
    let got: Vec<(String, String)> = x
        .occurrences
        .iter()
        .map(|o| match &o.when {
            hive_calendar::OccurrenceSpan::Timed { start, .. } => {
                (start.to_string(), o.title.clone())
            }
            hive_calendar::OccurrenceSpan::AllDay { .. } => panic!(),
        })
        .collect();
    assert_eq!(got.len(), 4);
    assert_eq!(
        got[1],
        ("2027-03-23T10:00:00Z".into(), "Jour fixe 🐝".into())
    );
    assert_eq!(
        [got[2].0.as_str(), got[3].0.as_str()],
        ["2027-03-30T07:00:00Z", "2027-04-13T07:00:00Z"]
    );
    let hints = conflict_hints(&reader, id(EVENT)).unwrap();
    assert_eq!(hints.len(), 1);
    let mut both = vec![hints[0].current.clone(), hints[0].others[0].clone()];
    both.sort();
    assert_eq!(both, ["Jour fixe (Desktop)", "Jour fixe (Handy)"]);
}

#[test]
fn format_guard_calendar_fixture() {
    let reader = load_fixture("calendar.bin", PRIVATE);
    let c = load_calendar(&reader, id(PRIVATE)).unwrap();
    assert_eq!(
        (c.name.as_str(), c.sort_key.as_str(), c.schema),
        ("privat", "privat", 1)
    );
    assert_eq!(c.color, Some(CalendarColor([0x33, 0x66, 0x99])));
    assert_eq!((c.deleted_at, c.space), (None, space()));
}

/// Calendars and events made before there was a server move into the Personal space as they are.
#[test]
fn records_made_without_a_server_join_the_space() {
    let mut d = Replica::new(MemoryStore::new(), XorSeal).with_actor(Space::Local, Actor([1; 16]));
    let mut own = calendar(PRIVATE, "privat");
    own.space = Space::Local;
    create_calendar(&mut d, &own, at(1)).unwrap();
    let mut event = jour_fixe();
    event.space = Space::Local;
    create_event(&mut d, &event, at(2)).unwrap();
    let adopted = d
        .adopt_local(&space(), Actor([2; 16]), &[&hive_calendar::REKEY], at(3))
        .unwrap();
    assert_eq!((adopted.documents, adopted.moved.len()), (2, 0));
    assert_eq!(load_event(&d, event.id).unwrap().space, space());
}
