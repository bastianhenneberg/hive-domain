//! hive-record: lossless field names, the first tasks form, folding and guarded writes.

#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

use hive_record::ical::{field_to_prop, fold, prop_to_field};
use hive_record::{UPDATED_AT, WriteError, ms, write};
use hive_sync::doc::{Actor, Edit, MemoryStore, Replica, Value};
use hive_sync::envelope::{DocumentId, NoSeal, Space};
use jiff::Timestamp;

fn at(s: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + s).unwrap()
}

#[test]
fn field_names_are_lossless() {
    let names = [
        "priority",
        "foo_bar",
        "foo-bar",
        "Foo",
        "a/b",
        "override/20270323T090000/mood",
        "Ü🐝",
        "x--y",
        "9",
    ];
    let mut props = Vec::new();
    for f in names {
        let p = field_to_prop(f);
        assert!(
            p.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-'),
            "{p}"
        );
        assert_eq!(prop_to_field(&p).as_deref(), Some(f), "{p}");
        props.push(p);
    }
    props.sort();
    props.dedup();
    assert_eq!(props.len(), names.len(), "no two names share a property");
    assert_eq!(prop_to_field("X-HIVE-FIELD-"), None);
    assert_eq!(prop_to_field("X-HIVE-FIELD-A--4"), None);
    assert_eq!(prop_to_field("X-OTHER-A"), None);
}

#[test]
fn an_underscore_survives_anywhere() {
    // Every name of up to five characters of these: each is written so that it reads back, and
    // no two share a property.
    let alphabet = ['a', '4', '_', '/', '-'];
    let mut names = vec![String::new()];
    let mut props = std::collections::BTreeMap::new();
    for _ in 0..5 {
        names = names
            .iter()
            .flat_map(|n| alphabet.iter().map(move |c| format!("{n}{c}")))
            .collect();
        for name in &names {
            let prop = field_to_prop(name);
            assert_eq!(
                prop_to_field(&prop).as_deref(),
                Some(name.as_str()),
                "{prop}"
            );
            assert_eq!(props.insert(prop, name.clone()), None, "{name}");
        }
    }
}

#[test]
fn only_an_ambiguous_underscore_is_escaped() {
    for (field, prop) in [
        ("data/a/b_c", "X-HIVE-FIELD-DATA--2FA--2FB-C"),
        ("data/a/b__c", "X-HIVE-FIELD-DATA--2FA--2FB--5F-C"),
        ("data/a_/b", "X-HIVE-FIELD-DATA--2FA--5F--2FB"),
        ("_a_", "X-HIVE-FIELD--A-"),
    ] {
        assert_eq!(field_to_prop(field), prop);
    }
}

#[test]
fn old_task_field_form_reads_the_same() {
    // The first tasks form: upper case, `_` → `-`. Names of `a-z0-9_` are written the same.
    for (field, old) in [
        ("priority", "X-HIVE-FIELD-PRIORITY"),
        ("foo_bar", "X-HIVE-FIELD-FOO-BAR"),
        ("a1_b2", "X-HIVE-FIELD-A1-B2"),
    ] {
        assert_eq!(field_to_prop(field), old);
        assert_eq!(prop_to_field(old).as_deref(), Some(field));
        assert_eq!(prop_to_field(&old.to_lowercase()).as_deref(), Some(field));
    }
}

#[test]
fn fold_splits_at_75_octets_on_char_boundaries() {
    let raw = format!("SUMMARY:{}", "ü".repeat(60));
    let folded = fold(&raw);
    assert!(folded.ends_with("\r\n"));
    for l in folded.trim_end_matches("\r\n").split("\r\n") {
        assert!(l.len() <= 75, "{} octets", l.len());
    }
    assert_eq!(folded.trim_end_matches("\r\n").replace("\r\n ", ""), raw);
    assert_eq!(fold("A:b"), "A:b\r\n");
}

#[test]
fn write_skips_unchanged_and_refuses_newer_schema() {
    let space = Space::Local;
    let mut r = Replica::new(MemoryStore::new(), NoSeal).with_actor(space.clone(), Actor([1; 16]));
    let doc = DocumentId::new(at(0), [1; 10]);
    r.create(
        &space,
        "note",
        1,
        doc,
        &[Edit::set("title", Value::Str("a".into()))],
        at(0),
    )
    .unwrap();
    let same = vec![Edit::set("title", Value::Str("a".into()))];
    assert_eq!(write(&mut r, doc, same, at(1), 1).unwrap(), None);
    let new = vec![Edit::set("title", Value::Str("b".into()))];
    assert!(write(&mut r, doc, new.clone(), at(2), 1).unwrap().is_some());
    let view = r.view(doc).unwrap();
    assert_eq!(view.value(UPDATED_AT), Some(ms(at(2))));
    // A module that only knows schema 0 must not write a schema 1 document.
    assert!(matches!(
        write(&mut r, doc, new, at(3), 0),
        Err(WriteError::ReadOnly(d, 1)) if d == doc
    ));
}

#[test]
fn text_checks_reject_control_and_format() {
    use hive_record::text::{TextProblem, check_line, check_text, is_format};
    for bad in ["a\u{0}b", "a\u{202E}b", "a\u{200B}b", "a\u{FEFF}"] {
        assert_eq!(check_line(bad, 100), Err(TextProblem::Control), "{bad:?}");
        assert_eq!(check_text(bad, 100), Err(TextProblem::Control), "{bad:?}");
    }
    assert_eq!(check_line("a\nb", 100), Err(TextProblem::Control));
    assert_eq!(check_text("a\nb\tc\r\n", 100), Ok(()));
    assert_eq!(check_line("Äöü 🐝", 5), Ok(()));
    assert_eq!(check_line("Äöü 🐝!", 5), Err(TextProblem::TooLong));
    assert!(is_format('\u{2066}') && !is_format('a'));
}
