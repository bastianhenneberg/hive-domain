//! hive-calendar: expansion of series in a window, expected instants as lists.

#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

mod common;

use common::{EVENT, at, berlin, device, id, space, window, zoned, zones};
use hive_calendar::{
    Event, EventEnd, Expansion, NewEvent, OccurrenceSpan, ProblemKind, TimeValue, apply_ics,
    create_event, expand, load_event, parse_ics, to_ics,
};
use jiff::civil::{Date, date};
use jiff::tz::TimeZone;

fn event(n: u8, start: TimeValue, end: EventEnd, rule: Option<&str>) -> Event {
    let mut d = device(1);
    let new = NewEvent {
        id: id(n),
        space: space(),
        calendar_id: id(100),
        title: format!("e{n}"),
        description: String::new(),
        location: String::new(),
        start,
        end,
        rule: rule.map(|r| r.parse().unwrap()),
    };
    create_event(&mut d, &new, at(1)).unwrap();
    load_event(&d, id(n)).unwrap()
}

fn starts(x: &Expansion) -> Vec<String> {
    x.occurrences
        .iter()
        .map(|o| match &o.when {
            OccurrenceSpan::Timed { start, .. } => start.to_string(),
            OccurrenceSpan::AllDay { first, last } => format!("{first}..{last}"),
        })
        .collect()
}

fn run(events: &[Event], from: &str, to: &str) -> Expansion {
    let x = expand(events, window(from, to), &berlin(), &zones(), 1000);
    assert!(x.problems.is_empty(), "{:?}", x.problems);
    assert!(!x.truncated);
    x
}

fn hour(d: Date, h: i8, m: i8) -> TimeValue {
    zoned(d.at(h, m, 0, 0))
}

#[test]
fn weekly_over_dst_berlin() {
    let e = event(
        EVENT,
        hour(date(2027, 3, 16), 9, 0),
        EventEnd::At(hour(date(2027, 3, 16), 10, 0)),
        Some("FREQ=WEEKLY"),
    );
    let spring = run(
        std::slice::from_ref(&e),
        "2027-03-15T00:00:00Z",
        "2027-04-07T00:00:00Z",
    );
    assert_eq!(
        starts(&spring),
        [
            "2027-03-16T08:00:00Z",
            "2027-03-23T08:00:00Z",
            "2027-03-30T07:00:00Z",
            "2027-04-06T07:00:00Z"
        ]
    );
    // 09:00–10:00 stays one hour of wall clock after the switch.
    let OccurrenceSpan::Timed { start, end } = &spring.occurrences[2].when else {
        panic!()
    };
    assert_eq!(end.duration_since(*start).as_hours(), 1);
    let autumn = run(&[e], "2027-10-18T00:00:00Z", "2027-11-08T00:00:00Z");
    assert_eq!(
        starts(&autumn),
        [
            "2027-10-19T07:00:00Z",
            "2027-10-26T07:00:00Z",
            "2027-11-02T08:00:00Z"
        ]
    );
}

#[test]
fn daily_0230_gap_and_fold() {
    let spring = event(
        1,
        hour(date(2027, 3, 27), 2, 30),
        EventEnd::At(hour(date(2027, 3, 27), 3, 30)),
        Some("FREQ=DAILY"),
    );
    // 28.03. 02:30 does not exist: moved forward by the gap (03:30 CEST = 01:30Z).
    assert_eq!(
        starts(&run(
            &[spring],
            "2027-03-27T00:00:00Z",
            "2027-03-30T00:00:00Z"
        )),
        [
            "2027-03-27T01:30:00Z",
            "2027-03-28T01:30:00Z",
            "2027-03-29T00:30:00Z"
        ]
    );
    let autumn = event(
        2,
        hour(date(2027, 10, 30), 2, 30),
        EventEnd::Open,
        Some("FREQ=DAILY"),
    );
    // 31.10. 02:30 happens twice: the earlier one (CEST = 00:30Z).
    assert_eq!(
        starts(&run(
            &[autumn],
            "2027-10-30T00:00:00Z",
            "2027-11-02T00:00:00Z"
        )),
        [
            "2027-10-30T00:30:00Z",
            "2027-10-31T00:30:00Z",
            "2027-11-01T01:30:00Z"
        ]
    );
}

const SERIES_ICS: &str = "BEGIN:VCALENDAR\r
VERSION:2.0\r
PRODID:-//Test//EN\r
BEGIN:VEVENT\r
UID:UIDPLACEHOLDER\r
DTSTAMP:20270301T000000Z\r
SUMMARY:Jour fixe\r
DTSTART;TZID=Europe/Berlin:20270316T090000\r
DTEND;TZID=Europe/Berlin:20270316T100000\r
RRULE:FREQ=WEEKLY\r
EXDATE;TZID=Europe/Berlin:20270323T090000\r
EXDATE;TZID=Europe/Berlin:20270406T090000\r
RDATE;TZID=Europe/Berlin:20270401T140000\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:UIDPLACEHOLDER\r
DTSTAMP:20270301T000000Z\r
RECURRENCE-ID;TZID=Europe/Berlin:20270330T090000\r
DTSTART;TZID=Europe/Berlin:20270331T090000\r
DTEND;TZID=Europe/Berlin:20270331T100000\r
SUMMARY:Jour fixe (Mittwoch)\r
END:VEVENT\r
END:VCALENDAR\r
";

#[test]
fn exdate_rdate_and_override() {
    let text = SERIES_ICS.replace("UIDPLACEHOLDER", &id(EVENT).to_string());
    let mut d = device(1);
    let ics = parse_ics(&text).unwrap();
    assert_eq!(ics.len(), 1);
    apply_ics(&mut d, &ics[0], &space(), id(100), at(1)).unwrap();
    let e = load_event(&d, id(EVENT)).unwrap();
    let x = run(&[e], "2027-03-15T00:00:00Z", "2027-04-14T00:00:00Z");
    assert_eq!(
        starts(&x),
        [
            "2027-03-16T08:00:00Z",
            "2027-03-31T07:00:00Z",
            "2027-04-01T12:00:00Z",
            "2027-04-13T07:00:00Z"
        ]
    );
    let titles: Vec<(&str, bool)> = x
        .occurrences
        .iter()
        .map(|o| (o.title.as_str(), o.overridden))
        .collect();
    assert_eq!(
        titles,
        [
            ("Jour fixe", false),
            ("Jour fixe (Mittwoch)", true),
            ("Jour fixe", false),
            ("Jour fixe", false)
        ]
    );
}

#[test]
fn all_day_and_multi_day_overlap() {
    let trip = event(
        1,
        TimeValue::Date(date(2027, 3, 10)),
        EventEnd::At(TimeValue::Date(date(2027, 3, 13))),
        None,
    );
    let birthday = event(
        2,
        TimeValue::Date(date(2000, 3, 14)),
        EventEnd::Open,
        Some("FREQ=YEARLY"),
    );
    let gone = event(
        3,
        TimeValue::Date(date(2027, 3, 1)),
        EventEnd::At(TimeValue::Date(date(2027, 3, 12))),
        None,
    );
    // From 12.03. 00:00 Berlin: the trip (10.–12.) reaches in, the 1.–11. does not.
    let x = run(
        &[gone, birthday, trip],
        "2027-03-11T23:00:00Z",
        "2027-03-15T23:00:00Z",
    );
    assert_eq!(
        starts(&x),
        ["2027-03-10..2027-03-12", "2027-03-14..2027-03-14"]
    );
}

#[test]
fn count_and_until() {
    let count = event(
        1,
        hour(date(2027, 3, 1), 9, 0),
        EventEnd::Open,
        Some("FREQ=DAILY;COUNT=3"),
    );
    // UNTIL in UTC is inclusive: 16.03. 09:00 CET is exactly 08:00Z.
    let until = event(
        2,
        hour(date(2027, 3, 2), 9, 0),
        EventEnd::Open,
        Some("FREQ=WEEKLY;UNTIL=20270316T080000Z"),
    );
    let day = event(
        3,
        TimeValue::Date(date(2027, 3, 20)),
        EventEnd::Open,
        Some("FREQ=DAILY;UNTIL=20270322"),
    );
    assert_eq!(
        starts(&run(
            &[count, until, day],
            "2027-03-01T00:00:00Z",
            "2027-04-01T00:00:00Z"
        )),
        [
            "2027-03-01T08:00:00Z",
            "2027-03-02T08:00:00Z",
            "2027-03-02T08:00:00Z",
            "2027-03-03T08:00:00Z",
            "2027-03-09T08:00:00Z",
            "2027-03-16T08:00:00Z",
            "2027-03-20..2027-03-20",
            "2027-03-21..2027-03-21",
            "2027-03-22..2027-03-22"
        ]
    );
}

#[test]
fn monthly_ordinal_weekday_and_31st_skipped() {
    let last_friday = event(
        1,
        hour(date(2027, 1, 29), 18, 0),
        EventEnd::Open,
        Some("FREQ=MONTHLY;BYDAY=-1FR"),
    );
    let thirty_first = event(
        2,
        TimeValue::Floating(date(2027, 1, 31).at(10, 0, 0, 0)),
        EventEnd::Open,
        Some("FREQ=MONTHLY"),
    );
    let x = run(
        &[last_friday],
        "2027-01-01T00:00:00Z",
        "2027-06-01T00:00:00Z",
    );
    assert_eq!(
        starts(&x),
        [
            "2027-01-29T17:00:00Z",
            "2027-02-26T17:00:00Z",
            "2027-03-26T17:00:00Z",
            "2027-04-30T16:00:00Z",
            "2027-05-28T16:00:00Z"
        ]
    );
    let x = run(
        &[thirty_first],
        "2027-01-01T00:00:00Z",
        "2027-06-01T00:00:00Z",
    );
    assert_eq!(
        starts(&x),
        [
            "2027-01-31T09:00:00Z",
            "2027-03-31T08:00:00Z",
            "2027-05-31T08:00:00Z"
        ]
    );
}

#[test]
fn floating_in_view_tz_and_utc() {
    let floating = event(
        1,
        TimeValue::Floating(date(2027, 6, 1).at(9, 0, 0, 0)),
        EventEnd::Open,
        None,
    );
    let utc = event(
        2,
        TimeValue::Utc(date(2027, 6, 1).at(12, 0, 0, 0)),
        EventEnd::Open,
        None,
    );
    let w = window("2027-06-01T00:00:00Z", "2027-06-02T00:00:00Z");
    let events = [floating, utc];
    let in_berlin = expand(&events, w, &berlin(), &zones(), 10);
    assert_eq!(
        starts(&in_berlin),
        ["2027-06-01T07:00:00Z", "2027-06-01T12:00:00Z"]
    );
    let ny: TimeZone = zones().get("America/New_York").unwrap();
    let in_ny = expand(&events, w, &ny, &zones(), 10);
    assert_eq!(
        starts(&in_ny),
        ["2027-06-01T12:00:00Z", "2027-06-01T13:00:00Z"]
    );
}

#[test]
fn unknown_tzid_is_a_problem_not_utc() {
    let e = event(
        1,
        TimeValue::Zoned {
            local: date(2027, 6, 1).at(9, 0, 0, 0),
            tzid: "W. Europe Standard Time".into(),
        },
        EventEnd::Open,
        None,
    );
    let x = expand(
        &[e],
        window("2027-05-01T00:00:00Z", "2027-07-01T00:00:00Z"),
        &berlin(),
        &zones(),
        10,
    );
    assert_eq!(x.occurrences, []);
    assert_eq!(x.problems.len(), 1);
    assert_eq!(
        x.problems[0].kind,
        ProblemKind::UnknownTimeZone("W. Europe Standard Time".into())
    );
}

#[test]
fn unsupported_rule_part_kept_and_reported() {
    let rule = "FREQ=YEARLY;BYWEEKNO=20";
    let e = event(1, hour(date(2027, 1, 29), 9, 0), EventEnd::Open, Some(rule));
    let x = expand(
        std::slice::from_ref(&e),
        window("2027-01-01T00:00:00Z", "2027-06-01T00:00:00Z"),
        &berlin(),
        &zones(),
        10,
    );
    assert_eq!(starts(&x), ["2027-01-29T08:00:00Z"]);
    assert_eq!(
        x.problems[0].kind,
        ProblemKind::UnsupportedRule(vec!["BYWEEKNO=20".into()])
    );
    assert!(to_ics(&e).contains(&format!("RRULE:{rule}\r\n")));
    assert_eq!(e.rule_text.as_deref(), Some(rule));
}

#[test]
fn limit_reports_truncated() {
    let daily = event(
        1,
        hour(date(2027, 3, 1), 9, 0),
        EventEnd::Open,
        Some("FREQ=DAILY"),
    );
    let w = window("2027-03-01T00:00:00Z", "2027-03-11T00:00:00Z");
    let cut = expand(std::slice::from_ref(&daily), w, &berlin(), &zones(), 5);
    assert_eq!((cut.occurrences.len(), cut.truncated), (5, true));
    let all = expand(&[daily], w, &berlin(), &zones(), 10);
    assert_eq!((all.occurrences.len(), all.truncated), (10, false));
    // 30 February never comes: reported, the loop ends.
    let never = event(
        2,
        TimeValue::Date(date(2027, 1, 30)),
        EventEnd::Open,
        Some("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30"),
    );
    let x = expand(
        &[never],
        window("2027-01-01T00:00:00Z", "2028-01-01T00:00:00Z"),
        &berlin(),
        &zones(),
        10,
    );
    assert_eq!(x.problems[0].kind, ProblemKind::RuleYieldsNothing);
    assert_eq!(starts(&x), ["2027-01-30..2027-01-30"]);
}

#[test]
fn bysetpos_last_workday_of_month() {
    let rule = "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1";
    let parsed: hive_calendar::RecurrenceRule = rule.parse().unwrap();
    assert_eq!(
        (parsed.by_set_pos.as_slice(), parsed.to_string().as_str()),
        (&[-1][..], rule)
    );
    assert_eq!(parsed.not_expanded(), Vec::<String>::new());
    let last_workday = event(1, hour(date(2027, 1, 29), 9, 0), EventEnd::Open, Some(rule));
    assert_eq!(
        starts(&run(
            &[last_workday],
            "2027-01-01T00:00:00Z",
            "2027-06-01T00:00:00Z"
        )),
        [
            "2027-01-29T08:00:00Z",
            "2027-02-26T08:00:00Z",
            "2027-03-31T07:00:00Z",
            "2027-04-30T07:00:00Z",
            "2027-05-31T07:00:00Z"
        ]
    );
    let first_and_last_monday = event(
        2,
        hour(date(2027, 3, 1), 18, 0),
        EventEnd::Open,
        Some("FREQ=MONTHLY;BYDAY=MO;BYSETPOS=1,-1"),
    );
    assert_eq!(
        starts(&run(
            &[first_and_last_monday],
            "2027-03-01T00:00:00Z",
            "2027-05-01T00:00:00Z"
        )),
        [
            "2027-03-01T17:00:00Z",
            "2027-03-29T16:00:00Z",
            "2027-04-05T16:00:00Z",
            "2027-04-26T16:00:00Z"
        ]
    );
    for bad in [
        "FREQ=MONTHLY;BYSETPOS=0",
        "FREQ=MONTHLY;BYSETPOS=367",
        "FREQ=MONTHLY;BYSETPOS=x",
    ] {
        assert!(
            matches!(
                bad.parse::<hive_calendar::RecurrenceRule>(),
                Err(hive_calendar::RuleError::Part(_))
            ),
            "{bad}"
        );
    }
    let built = hive_calendar::RecurrenceRule::new(hive_calendar::Frequency::Monthly)
        .at_positions(vec![-1]);
    assert_eq!(built.to_string(), "FREQ=MONTHLY;BYSETPOS=-1");
}

#[test]
fn bysetpos_positive_with_count() {
    // The second of Monday, Wednesday, Friday each week: Wednesdays; COUNT counts after it.
    let e = event(
        1,
        hour(date(2027, 3, 3), 9, 0),
        EventEnd::Open,
        Some("FREQ=WEEKLY;BYDAY=MO,WE,FR;BYSETPOS=2;COUNT=3"),
    );
    assert_eq!(
        starts(&run(&[e], "2027-03-01T00:00:00Z", "2027-04-01T00:00:00Z")),
        [
            "2027-03-03T08:00:00Z",
            "2027-03-10T08:00:00Z",
            "2027-03-17T08:00:00Z"
        ]
    );
}
