use hive_time::{TimeError, TimeValue};
use jiff::civil::date;

fn all() -> [(TimeValue, &'static str); 4] {
    [
        (TimeValue::Date(date(2026, 12, 24)), "2026-12-24"),
        (
            TimeValue::Floating(date(2026, 12, 24).at(18, 0, 0, 0)),
            "2026-12-24T18:00:00",
        ),
        (
            TimeValue::Zoned {
                local: date(2027, 3, 28).at(2, 30, 0, 0),
                tzid: "Europe/Berlin".into(),
            },
            "2027-03-28T02:30:00[Europe/Berlin]",
        ),
        (
            TimeValue::Utc(date(2026, 12, 24).at(23, 59, 59, 0)),
            "2026-12-24T23:59:59Z",
        ),
    ]
}

#[test]
fn text_form_is_byte_stable() {
    for (v, text) in all() {
        assert_eq!(v.to_string(), text);
        assert_eq!(text.parse::<TimeValue>().unwrap(), v);
    }
}

#[test]
fn parse_rejects_invalid() {
    for bad in [
        "2026-13-01",
        "24.12.2026",
        "2026-12-24T25:00:00",
        "2026-12-24T09:00",
        "2026-12-24T09:00:00[Europe/Berlin",
        "",
    ] {
        assert_eq!(bad.parse::<TimeValue>(), Err(TimeError::Invalid), "{bad}");
    }
    for bad in ["2026-12-24T09:00:00[]", "2026-12-24T09:00:00[a\u{0}b]"] {
        assert_eq!(
            bad.parse::<TimeValue>(),
            Err(TimeError::InvalidTzid),
            "{bad}"
        );
    }
}

#[test]
fn ical_form_roundtrip() {
    let expected = [
        ("20261224", true, None),
        ("20261224T180000", false, None),
        ("20270328T023000", false, Some("Europe/Berlin")),
        ("20261224T235959Z", false, None),
    ];
    for ((v, _), (value, is_date, tzid)) in all().into_iter().zip(expected) {
        let form = v.to_ical();
        assert_eq!(
            (form.value.as_str(), form.is_date, form.tzid),
            (value, is_date, tzid)
        );
        assert_eq!(TimeValue::from_ical(value, is_date, tzid).unwrap(), v);
    }
    assert_eq!(
        TimeValue::from_ical("20261224T090000", false, Some("a;b")),
        Err(TimeError::InvalidTzid)
    );
    assert!(TimeValue::from_ical("2026122", false, None).is_err());
}

#[test]
fn check_rejects_bad_tzid() {
    for (v, _) in all() {
        assert_eq!(v.check(), Ok(()));
    }
    for tzid in ["", "Europe/Berlin]", "a\u{202e}\u{7}"] {
        let v = TimeValue::Zoned {
            local: date(2026, 12, 24).at(9, 0, 0, 0),
            tzid: tzid.into(),
        };
        assert_eq!(v.check(), Err(TimeError::InvalidTzid), "{tzid:?}");
    }
}
