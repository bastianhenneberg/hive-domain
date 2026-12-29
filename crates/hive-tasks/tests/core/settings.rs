use hive_sync::doc::{Edit, Value};
use hive_sync::envelope::Space;
use hive_tasks::{
    SettingsPatch, TaskError, Weight, WeightError, Weights, load_settings, settings_id,
    update_settings,
};

use crate::{Device, KEY, at, device};

pub(crate) fn weight(thousandths: i32) -> Weight {
    Weight::from_thousandths(thousandths).unwrap()
}

fn patch(path: &str, thousandths: Option<i32>) -> SettingsPatch {
    SettingsPatch::default().weight(path, thousandths.map(weight))
}

fn save(d: &mut Device, patch: &SettingsPatch, s: i64) -> bool {
    update_settings(d, &Space::Local, &KEY, patch, at(s))
        .unwrap()
        .is_some()
}

#[test]
fn without_a_document_the_defaults_hold() {
    let mut d = device(1);
    let settings = load_settings(&d, &Space::Local, &KEY).unwrap();
    assert!(settings.urgency_enabled);
    assert_eq!(settings.weights, Weights::default());
    assert!(!save(&mut d, &SettingsPatch::default(), 1));
    assert!(!save(&mut d, &patch("due/max", None), 1));
    assert!(!d.exists(settings_id(&KEY)).unwrap());
}

#[test]
fn urgency_is_switched_off_and_on() {
    let mut d = device(1);
    for (enabled, s) in [(false, 1), (true, 2)] {
        let switch = SettingsPatch::default().urgency_enabled(enabled);
        assert!(save(&mut d, &switch, s));
        assert!(!save(&mut d, &switch, s + 10));
        let settings = load_settings(&d, &Space::Local, &KEY).unwrap();
        assert_eq!(settings.urgency_enabled, enabled);
    }
}

#[test]
fn a_weight_is_changed_and_goes_back() {
    let mut d = device(1);
    assert!(save(&mut d, &patch("priority/high", Some(6500)), 1));
    let read = |d: &Device| load_settings(d, &Space::Local, &KEY).unwrap().weights;
    assert_eq!(read(&d).get("priority/high"), Some(weight(6500)));
    assert!(save(&mut d, &patch("priority/high", None), 2));
    assert_eq!(read(&d), Weights::default());
}

#[test]
fn a_weight_of_nothing_or_out_of_range_is_refused() {
    let mut d = device(1);
    for path in [
        "",
        "priority",
        "priority/extreme",
        "status/done",
        "due/min",
        "factor/No",
        "type/x_a",
        "type/x_a/field/x_a/b",
        "type/x_a/type/x_a/due/max",
        "value/mail/account",
        "weight/due/max",
    ] {
        let result = update_settings(&mut d, &Space::Local, &KEY, &patch(path, Some(1000)), at(1));
        assert!(
            matches!(result, Err(TaskError::Weight(WeightError::UnknownPath(_)))),
            "{path}"
        );
    }
    for (path, value) in [
        ("due/window_days", 0),
        ("due/window_days", 366_000),
        ("due/window_days", 1500),
        ("type/mail/due/window_days", -1000),
    ] {
        let result = update_settings(
            &mut d,
            &Space::Local,
            &KEY,
            &patch(path, Some(value)),
            at(1),
        );
        assert!(
            matches!(result, Err(TaskError::Weight(WeightError::OutOfRange(_)))),
            "{path} {value}"
        );
    }
    assert_eq!(Weight::from_thousandths(1_000_001), None);
    assert!(!d.exists(settings_id(&KEY)).unwrap());
    // Every built-in weight passes its own check.
    let mut again = Weights::default();
    for (path, weight) in Weights::standard().iter() {
        again.set(path, weight).unwrap();
    }
    assert_eq!(again, Weights::standard());
}

#[test]
fn a_weight_this_version_cannot_use_is_passed_over() {
    let mut d = device(1);
    save(&mut d, &patch("due/max", Some(9000)), 1);
    let id = settings_id(&KEY);
    let foreign = [
        Edit::set("weight/age/max", Value::Str("much".into())),
        Edit::set("weight/due/window_days", Value::Int(0)),
        Edit::set("weight/moon/full", Value::Int(1000)),
        Edit::set("weight/priority/low", Value::Int(i64::MAX)),
    ];
    d.edit(id, &foreign, at(2)).unwrap();
    let weights = load_settings(&d, &Space::Local, &KEY).unwrap().weights;
    assert_eq!(
        weights.iter().collect::<Vec<_>>(),
        [("due/max", weight(9000))]
    );
}
