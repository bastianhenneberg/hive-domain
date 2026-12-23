//! hive-calendar: VEVENT export and import.

mod common;

use common::{EVENT, PRIVATE, at, device, id, jour_fixe, space, zoned};
use hive_calendar::{
    CalendarError, EventEnd, EventPatch, NewEvent, OccurrenceKey, TimeValue, apply_ics,
    cancel_occurrence, create_event, load_event, parse_ics, to_ics, update_event,
};
use jiff::civil::date;

fn without_heads(ics: &str) -> String {
    ics.replace("\r\n ", "")
        .lines()
        .filter(|l| !l.starts_with("X-HIVE-HEADS"))
        .collect::<Vec<_>>()
        .join("\n")
}

const RICH: &str = "BEGIN:VCALENDAR\r
VERSION:2.0\r
PRODID:-//Other//Program//EN\r
BEGIN:VTIMEZONE\r
TZID:Europe/Berlin\r
BEGIN:DAYLIGHT\r
TZOFFSETFROM:+0100\r
TZOFFSETTO:+0200\r
DTSTART:19700329T020000\r
RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r
END:DAYLIGHT\r
BEGIN:STANDARD\r
TZOFFSETFROM:+0200\r
TZOFFSETTO:+0100\r
DTSTART:19701025T030000\r
RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r
END:STANDARD\r
END:VTIMEZONE\r
BEGIN:VEVENT\r
UID:UIDPLACEHOLDER\r
DTSTAMP:20270301T000000Z\r
SUMMARY:Jour fixe mit einem sehr langen Titel\\, Ümlauten und Semikolon\\; der ü\r
 ber 75 Oktette geht\r
DESCRIPTION:Zeile 1\\nKomma\\, Semikolon\\; Backslash \\\\ Doppelpunkt: Ende\r
LOCATION:Büro\\, 2. OG\r
STATUS:TENTATIVE\r
DTSTART;TZID=Europe/Berlin:20270316T090000\r
DTEND;TZID=Europe/Berlin:20270316T100000\r
RRULE:FREQ=WEEKLY;BYDAY=TU;COUNT=10\r
EXDATE;TZID=Europe/Berlin:20270323T090000\r
RDATE;TZID=Europe/Berlin:20270401T140000\r
ORGANIZER;CN=\"Chef, Anna\":mailto:chef@example.org\r
ATTENDEE;CN=Ben;PARTSTAT=ACCEPTED;ROLE=REQ-PARTICIPANT:mailto:ben@example.org\r
X-HIVE-CALENDAR-ID:CALPLACEHOLDER\r
X-HIVE-FIELD-PRIORITY;VALUE=INTEGER:3\r
X-APPLE-TRAVEL-ADVISORY-BEHAVIOR:AUTOMATIC\r
X-FOREIGN;VALUE=TEXT:a\\, b\r
BEGIN:VALARM\r
UID:alarm-1\r
ACTION:DISPLAY\r
TRIGGER:-PT15M\r
DESCRIPTION:Erinnerung\r
END:VALARM\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:UIDPLACEHOLDER\r
DTSTAMP:20270301T000000Z\r
RECURRENCE-ID;TZID=Europe/Berlin:20270330T090000\r
DTSTART;TZID=Europe/Berlin:20270330T090000\r
DTEND;TZID=Europe/Berlin:20270330T100000\r
SUMMARY:Jour fixe mit einem sehr langen Titel\\, Ümlauten und Semikolon\\; der ü\r
 ber 75 Oktette geht\r
LOCATION:Raum 3\r
X-OVR-NOTE:nur heute\r
END:VEVENT\r
END:VCALENDAR\r
";

fn rich() -> String {
    RICH.replace("UIDPLACEHOLDER", &id(EVENT).to_string())
        .replace("CALPLACEHOLDER", &id(PRIVATE).to_string())
}

#[test]
fn vevent_roundtrip_keeps_everything() {
    let mut a = device(1);
    let parsed = parse_ics(&rich()).unwrap();
    apply_ics(&mut a, &parsed[0], &space(), id(99), at(1)).unwrap();
    let first = load_event(&a, id(EVENT)).unwrap();
    assert_eq!(
        first.title,
        "Jour fixe mit einem sehr langen Titel, Ümlauten und Semikolon; der über 75 Oktette geht"
    );
    assert_eq!(
        first.description,
        "Zeile 1\nKomma, Semikolon; Backslash \\ Doppelpunkt: Ende"
    );
    assert_eq!(first.location, "Büro, 2. OG");
    assert_eq!(first.calendar_id, Some(id(PRIVATE)));
    let key: OccurrenceKey = "20270330T090000".parse().unwrap();
    let ov = &first.overrides[&key];
    assert_eq!(
        (ov.title.as_deref(), ov.location.as_deref()),
        (None, Some("Raum 3"))
    );
    assert_eq!(ov.start, None);
    assert_eq!(first.alarms.keys().collect::<Vec<_>>(), ["alarm-1"]);
    assert_eq!(
        first.extra.get("priority"),
        Some(&hive_sync::doc::Value::Int(3))
    );
    let exported = to_ics(&first);
    for needle in [
        "RRULE:FREQ=WEEKLY;BYDAY=TU;COUNT=10\r\n",
        "EXDATE;TZID=Europe/Berlin:20270323T090000\r\n",
        "RDATE;TZID=Europe/Berlin:20270401T140000\r\n",
        "RECURRENCE-ID;TZID=Europe/Berlin:20270330T090000\r\n",
        "ORGANIZER;CN=\"Chef, Anna\":mailto:chef@example.org\r\n",
        "PARTSTAT=ACCEPTED",
        "BEGIN:VALARM\r\nUID:alarm-1\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\n",
        "BEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\nBEGIN:DAYLIGHT\r\n",
        "X-APPLE-TRAVEL-ADVISORY-BEHAVIOR:AUTOMATIC\r\n",
        "X-FOREIGN;VALUE=TEXT:a\\, b\r\n",
        "X-OVR-NOTE:nur heute\r\n",
        "X-HIVE-FIELD-PRIORITY;VALUE=INTEGER:3\r\n",
        "STATUS:TENTATIVE\r\n",
    ] {
        assert!(exported.contains(needle), "{needle} missing in\n{exported}");
    }
    assert!(exported.lines().all(|l| l.len() <= 75), "{exported}");
    // Into a second device and out again: the same text.
    let mut b = device(2);
    apply_ics(
        &mut b,
        &parse_ics(&exported).unwrap()[0],
        &space(),
        id(98),
        at(2),
    )
    .unwrap();
    let second = load_event(&b, id(EVENT)).unwrap();
    assert_eq!(without_heads(&to_ics(&second)), without_heads(&exported));
    // And back into the first: nothing to change.
    assert_eq!(
        apply_ics(
            &mut a,
            &parse_ics(&exported).unwrap()[0],
            &space(),
            id(99),
            at(3)
        )
        .unwrap(),
        None
    );
}

#[test]
fn vevent_import_changes_only_differing_fields() {
    let mut d = device(1);
    create_event(&mut d, &jour_fixe(), at(1)).unwrap();
    let old = to_ics(&load_event(&d, id(EVENT)).unwrap());
    // After the export, the app changes the description and cancels an occurrence.
    let patch = EventPatch {
        description: Some("Neue Agenda.".into()),
        ..EventPatch::default()
    };
    update_event(&mut d, id(EVENT), &patch, at(2)).unwrap();
    let key: OccurrenceKey = "20270323T090000".parse().unwrap();
    cancel_occurrence(&mut d, id(EVENT), &key, at(3)).unwrap();
    // The old text comes back with only the title changed.
    let edited = old.replace("SUMMARY:Jour fixe", "SUMMARY:Jour fixe (neu)");
    assert_ne!(edited, old);
    apply_ics(
        &mut d,
        &parse_ics(&edited).unwrap()[0],
        &space(),
        id(99),
        at(4),
    )
    .unwrap()
    .unwrap();
    let e = load_event(&d, id(EVENT)).unwrap();
    assert_eq!(e.title, "Jour fixe (neu)");
    assert_eq!(e.description, "Neue Agenda.");
    assert!(e.exdates.contains(&key));
    assert_eq!(e.location, "Büro");
}

#[test]
fn foreign_ics_import_then_reimport_is_noop() {
    let text = rich()
        .lines()
        .filter(|l| !l.starts_with("X-HIVE"))
        .collect::<Vec<_>>()
        .join("\r\n");
    let mut d = device(1);
    let parsed = parse_ics(&text).unwrap();
    assert!(
        apply_ics(&mut d, &parsed[0], &space(), id(PRIVATE), at(1))
            .unwrap()
            .is_some()
    );
    let e = load_event(&d, id(EVENT)).unwrap();
    assert_eq!((e.calendar_id, &e.space), (Some(id(PRIVATE)), &space()));
    assert_eq!(
        apply_ics(&mut d, &parsed[0], &space(), id(PRIVATE), at(2)).unwrap(),
        None
    );
    assert!(to_ics(&e).contains("X-APPLE-TRAVEL-ADVISORY-BEHAVIOR:AUTOMATIC\r\n"));
}

#[test]
fn event_time_kinds_roundtrip() {
    let kinds = [
        (
            TimeValue::Date(date(2027, 3, 10)),
            EventEnd::At(TimeValue::Date(date(2027, 3, 13))),
            "DTSTART;VALUE=DATE:20270310\r\nDTEND;VALUE=DATE:20270313\r\n",
        ),
        (
            TimeValue::Floating(date(2027, 6, 1).at(9, 0, 0, 0)),
            EventEnd::For("PT1H30M".parse().unwrap()),
            "DTSTART:20270601T090000\r\nDURATION:PT1H30M\r\n",
        ),
        (
            TimeValue::Utc(date(2027, 6, 1).at(12, 0, 0, 0)),
            EventEnd::Open,
            "DTSTART:20270601T120000Z\r\n",
        ),
        (
            zoned(date(2027, 6, 1).at(9, 0, 0, 0)),
            EventEnd::At(TimeValue::Utc(date(2027, 6, 1).at(8, 0, 0, 0))),
            "DTSTART;TZID=Europe/Berlin:20270601T090000\r\nDTEND:20270601T080000Z\r\n",
        ),
    ];
    let mut d = device(1);
    for (n, (start, end, lines)) in (10u8..).zip(kinds) {
        let new = NewEvent {
            id: id(n),
            start: start.clone(),
            end: end.clone(),
            rule: None,
            ..jour_fixe()
        };
        create_event(&mut d, &new, at(1)).unwrap();
        let ics = to_ics(&load_event(&d, id(n)).unwrap());
        assert!(ics.contains(lines), "{lines} in\n{ics}");
        let back = &parse_ics(&ics).unwrap()[0];
        assert_eq!((&back.start, &back.end), (&start, &end));
    }
}

#[test]
fn thisandfuture_is_an_explicit_error() {
    let text = rich().replace(
        "RECURRENCE-ID;TZID=Europe/Berlin:20270330T090000",
        "RECURRENCE-ID;RANGE=THISANDFUTURE;TZID=Europe/Berlin:20270330T090000",
    );
    assert!(matches!(
        parse_ics(&text),
        Err(CalendarError::Unsupported(
            "RECURRENCE-ID;RANGE=THISANDFUTURE"
        ))
    ));
}
