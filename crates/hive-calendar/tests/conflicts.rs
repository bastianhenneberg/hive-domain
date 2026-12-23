//! hive-calendar: the conflict cases of the calendar world, with two offline devices synced
//! over a blind relay.

#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

mod common;

use common::{EVENT, Pair, WORK, at, berlin, id, window, zoned, zones};
use hive_calendar::{
    Attendee, EventEnd, EventPatch, HintField, OccurrenceKey, OccurrencePatch, OccurrenceSpan,
    cancel_occurrence, conflict_hints, delete_event, expand, move_event, restore_event,
    set_attendee, update_event, update_occurrence,
};
use jiff::civil::date;

/// (start in UTC, title, overridden, detached) of every occurrence in the window, on both
/// devices (which must agree).
fn shown(p: &Pair, from: &str, to: &str) -> Vec<(String, String, bool, bool)> {
    let list = |d: &common::Device| {
        let e = hive_calendar::load_event(d, id(EVENT)).unwrap();
        let x = expand(&[e], window(from, to), &berlin(), &zones(), 100);
        assert!(x.problems.is_empty(), "{:?}", x.problems);
        x.occurrences
            .into_iter()
            .map(|o| {
                let OccurrenceSpan::Timed { start, .. } = o.when else {
                    panic!("timed expected");
                };
                (start.to_string(), o.title, o.overridden, o.detached)
            })
            .collect::<Vec<_>>()
    };
    let a = list(&p.desk);
    assert_eq!(a, list(&p.phone));
    a
}

fn key(s: &str) -> OccurrenceKey {
    s.parse().unwrap()
}

fn moved(h: u8) -> OccurrencePatch {
    OccurrencePatch {
        start: Some(zoned(date(2027, 3, 23).at(
            i8::try_from(h).unwrap(),
            0,
            0,
            0,
        ))),
        end: Some(zoned(date(2027, 3, 23).at(
            i8::try_from(h + 1).unwrap(),
            0,
            0,
            0,
        ))),
        ..OccurrencePatch::default()
    }
}

fn series_at(h: i8) -> EventPatch {
    EventPatch {
        start: Some(zoned(date(2027, 3, 16).at(h, 0, 0, 0))),
        end: Some(EventEnd::At(zoned(date(2027, 3, 16).at(h + 1, 0, 0, 0)))),
        ..EventPatch::default()
    }
}

#[test]
fn c1_same_start_hint_on_both() {
    let mut p = Pair::new();
    update_event(&mut p.desk, id(EVENT), &series_at(10), at(10)).unwrap();
    update_event(&mut p.phone, id(EVENT), &series_at(11), at(11)).unwrap();
    p.sync();
    let e = p.same_event();
    for d in [&p.desk, &p.phone] {
        let hints = conflict_hints(d, id(EVENT)).unwrap();
        let fields: Vec<HintField> = hints.iter().map(|h| h.field).collect();
        assert_eq!(fields, [HintField::Start, HintField::End], "{hints:?}");
        let start = &hints[0];
        let mut both = vec![start.current.clone(), start.others[0].clone()];
        both.sort();
        assert_eq!(
            both,
            [
                "2027-03-16T10:00:00[Europe/Berlin]",
                "2027-03-16T11:00:00[Europe/Berlin]"
            ]
        );
        assert_eq!(start.current, e.start.as_ref().unwrap().to_string());
        assert_eq!(start.occurrence, None);
    }
    // Taking over the other value ends the hint.
    let other = conflict_hints(&p.desk, id(EVENT)).unwrap()[0].others[0].clone();
    let h: i8 = other[11..13].parse().unwrap();
    update_event(&mut p.desk, id(EVENT), &series_at(h), at(12)).unwrap();
    p.sync();
    assert_eq!(conflict_hints(&p.phone, id(EVENT)).unwrap(), []);
}

#[test]
fn c2_series_title_vs_moved_occurrence() {
    let mut p = Pair::new();
    let rename = EventPatch {
        title: Some("Team-Runde".into()),
        location: Some("Raum 2".into()),
        ..EventPatch::default()
    };
    update_event(&mut p.desk, id(EVENT), &rename, at(10)).unwrap();
    update_occurrence(
        &mut p.phone,
        id(EVENT),
        &key("20270323T090000"),
        &moved(11),
        at(11),
    )
    .unwrap();
    p.sync();
    let e = p.same_event();
    assert_eq!(e.location, "Raum 2");
    assert_eq!(
        shown(&p, "2027-03-15T00:00:00Z", "2027-04-01T00:00:00Z"),
        [
            (
                "2027-03-16T08:00:00Z".into(),
                "Team-Runde".into(),
                false,
                false
            ),
            (
                "2027-03-23T10:00:00Z".into(),
                "Team-Runde".into(),
                true,
                false
            ),
            (
                "2027-03-30T07:00:00Z".into(),
                "Team-Runde".into(),
                false,
                false
            ),
        ]
    );
    assert_eq!(conflict_hints(&p.desk, id(EVENT)).unwrap(), []);
}

#[test]
fn c3_series_shift_vs_moved_occurrence() {
    let mut p = Pair::new();
    update_event(&mut p.desk, id(EVENT), &series_at(10), at(10)).unwrap();
    update_occurrence(
        &mut p.phone,
        id(EVENT),
        &key("20270323T090000"),
        &moved(11),
        at(11),
    )
    .unwrap();
    p.sync();
    // The exception keeps its place (matched by date), nothing shows twice or detached.
    assert_eq!(
        shown(&p, "2027-03-15T00:00:00Z", "2027-04-01T00:00:00Z"),
        [
            (
                "2027-03-16T09:00:00Z".into(),
                "Jour fixe".into(),
                false,
                false
            ),
            (
                "2027-03-23T10:00:00Z".into(),
                "Jour fixe".into(),
                true,
                false
            ),
            (
                "2027-03-30T08:00:00Z".into(),
                "Jour fixe".into(),
                false,
                false
            ),
        ]
    );
}

#[test]
fn c4_series_deleted_vs_occurrence_edited() {
    let mut p = Pair::new();
    delete_event(&mut p.desk, id(EVENT), "bastian", at(10)).unwrap();
    let only = OccurrencePatch {
        title: Some("Nur Dienstag".into()),
        ..OccurrencePatch::default()
    };
    update_occurrence(
        &mut p.phone,
        id(EVENT),
        &key("20270323T090000"),
        &only,
        at(11),
    )
    .unwrap();
    p.sync();
    let e = p.same_event();
    assert_eq!(e.deleted_at, Some(at(10)));
    assert_eq!(
        e.overrides[&key("20270323T090000")].title.as_deref(),
        Some("Nur Dienstag")
    );
    assert_eq!(
        shown(&p, "2027-03-15T00:00:00Z", "2027-04-01T00:00:00Z"),
        []
    );
    restore_event(&mut p.phone, id(EVENT), at(12)).unwrap();
    p.sync();
    assert_eq!(
        shown(&p, "2027-03-22T00:00:00Z", "2027-03-24T00:00:00Z"),
        [(
            "2027-03-23T08:00:00Z".into(),
            "Nur Dienstag".into(),
            true,
            false
        )]
    );
}

#[test]
fn c5_moved_calendar_vs_renamed() {
    let mut p = Pair::new();
    move_event(&mut p.desk, id(EVENT), id(WORK), at(10)).unwrap();
    let rename = EventPatch {
        title: Some("Umbenannt".into()),
        ..EventPatch::default()
    };
    update_event(&mut p.phone, id(EVENT), &rename, at(11)).unwrap();
    p.sync();
    let e = p.same_event();
    assert_eq!(
        (e.calendar_id, e.title.as_str()),
        (Some(id(WORK)), "Umbenannt")
    );
    assert_eq!(conflict_hints(&p.desk, id(EVENT)).unwrap(), []);
}

#[test]
fn c6_description_merged() {
    let mut p = Pair::new();
    let desk = EventPatch {
        description: Some("Agenda. Bitte vorbereiten.".into()),
        ..EventPatch::default()
    };
    let phone = EventPatch {
        description: Some("Neue Agenda.".into()),
        ..EventPatch::default()
    };
    update_event(&mut p.desk, id(EVENT), &desk, at(10)).unwrap();
    update_event(&mut p.phone, id(EVENT), &phone, at(11)).unwrap();
    p.sync();
    assert_eq!(
        p.same_event().description,
        "Neue Agenda. Bitte vorbereiten."
    );
}

#[test]
fn c7_cancel_and_invite_on_both_devices() {
    let mut p = Pair::new();
    cancel_occurrence(&mut p.desk, id(EVENT), &key("20270323T090000"), at(10)).unwrap();
    cancel_occurrence(&mut p.phone, id(EVENT), &key("20270330T090000"), at(11)).unwrap();
    let anna = Attendee::new("Anna@Example.org", Some("Anna, B.")).unwrap();
    let ben = Attendee::new("ben@example.org", None).unwrap();
    set_attendee(&mut p.desk, id(EVENT), &anna, at(12)).unwrap();
    set_attendee(&mut p.phone, id(EVENT), &ben, at(13)).unwrap();
    p.sync();
    let e = p.same_event();
    assert_eq!(
        e.attendees.keys().collect::<Vec<_>>(),
        ["anna@example.org", "ben@example.org"]
    );
    assert_eq!(
        e.attendees["anna@example.org"].name.as_deref(),
        Some("Anna, B.")
    );
    let starts: Vec<String> = shown(&p, "2027-03-15T00:00:00Z", "2027-04-14T00:00:00Z")
        .into_iter()
        .map(|o| o.0)
        .collect();
    assert_eq!(
        starts,
        [
            "2027-03-16T08:00:00Z",
            "2027-04-06T07:00:00Z",
            "2027-04-13T07:00:00Z"
        ]
    );
}
