//! Where a task came from: the field, its checks, VTODO both ways, and v0.7.0, which does not
//! know it.

#![expect(clippy::unwrap_used, reason = "test helpers outside #[test] functions")]

use hive_sync::doc::{Actor, Edit, MemoryStore, Replica, Value};
use hive_sync::envelope::{DocumentId, NoSeal, Space};
use hive_tasks::{
    MailFingerprint, MessageId, NewTask, Origin, OriginError, Task, TaskPatch, Types, apply_vtodo,
    create_task, from_vtodo, load_task, to_vtodo, update_task,
};
use jiff::Timestamp;

type Device = Replica<MemoryStore, NoSeal>;

const MAIL: &str = "mid:one%2F2@example.org";

fn at(s: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + s).unwrap()
}

fn id(n: u8) -> DocumentId {
    DocumentId::new(at(0), [n; 10])
}

fn mail(message_id: &str) -> Origin {
    Origin::Mail(MessageId::new(message_id).unwrap())
}

fn device(actor: u8) -> Device {
    Replica::new(MemoryStore::new(), NoSeal).with_actor(Space::Local, Actor([actor; 16]))
}

/// A device with one task from `origin`.
fn with_task(actor: u8, origin: Option<Origin>) -> Device {
    let mut d = device(actor);
    let task = NewTask {
        id: id(2),
        space: Space::Local,
        list_id: id(1),
        sort_key: "a".into(),
        title: "Answer".into(),
        notes: "Soon.".into(),
        due: None,
        origin,
        ..NewTask::new(id(0), Space::Local, id(0), "", "")
    };
    create_task(&mut d, &task, &Types::standard(), at(1)).unwrap();
    d
}

fn task(d: &Device) -> Task {
    load_task(d, id(2)).unwrap()
}

fn stored(d: &Device) -> Option<Value> {
    d.view(id(2)).unwrap().value("origin")
}

fn set(d: &mut Device, origin: Option<Origin>) -> bool {
    let patch = TaskPatch {
        origin: Some(origin),
        ..TaskPatch::default()
    };
    update_task(d, id(2), &patch, &Types::standard(), at(5))
        .unwrap()
        .is_some()
}

fn import(d: &mut Device, text: &str) -> bool {
    apply_vtodo(d, &from_vtodo(text).unwrap(), &Space::Local, at(9))
        .unwrap()
        .is_some()
}

#[test]
fn the_origin_is_set_changed_and_removed() {
    let mut d = with_task(1, Some(mail("<one/2@example.org>")));
    assert_eq!(task(&d).origin, Some(mail("one/2@example.org")));
    assert_eq!(stored(&d), Some(Value::Str(MAIL.into())));
    assert!(!set(&mut d, Some(mail("one/2@example.org"))), "the same");
    assert!(set(&mut d, Some(mail("other@example.org"))));
    assert_eq!(task(&d).origin, Some(mail("other@example.org")));
    // Another field leaves it alone.
    let title = TaskPatch {
        title: Some("Later".into()),
        ..TaskPatch::default()
    };
    update_task(&mut d, id(2), &title, &Types::standard(), at(6)).unwrap();
    assert_eq!(task(&d).origin, Some(mail("other@example.org")));
    assert!(set(&mut d, None));
    assert_eq!((task(&d).origin, task(&d).extra.len()), (None, 0));
    // A task without one does not get the field.
    assert_eq!(stored(&with_task(2, None)), None);
}

#[test]
fn a_message_id_survives_as_a_uri() {
    for (message_id, uri) in [
        (
            "a.b-c_d~1+x=y$z@example.org",
            "mid:a.b-c_d~1+x=y$z@example.org",
        ),
        (
            "50%/off?#&;,:\"@example.org",
            "mid:50%25%2Foff%3F%23%26%3B%2C%3A%22@example.org",
        ),
        ("grüße@example.org", "mid:gr%C3%BC%C3%9Fe@example.org"),
        ("no-at-sign", "mid:no-at-sign"),
    ] {
        assert_eq!(mail(message_id).uri(), uri);
        assert_eq!(Origin::from_uri(uri), Ok(mail(message_id)));
    }
    assert_eq!(Origin::from_uri("MID:a%40b"), Ok(mail("a@b")));
}

#[test]
fn what_is_no_message_id_is_refused() {
    for (bad, error) in [
        ("", OriginError::Empty),
        (" <> ", OriginError::Empty),
        ("a b@example.org", OriginError::Characters),
        ("a@example.org\r\nBcc: x", OriginError::Characters),
        ("a\u{202e}b@example.org", OriginError::Characters),
        ("a\u{a0}b@example.org", OriginError::Characters),
        ("<a@example.org> <b@example.org>", OriginError::Characters),
        ("<a@example.org", OriginError::Characters),
        (&"x".repeat(999), OriginError::TooLong),
    ] {
        assert_eq!(MessageId::new(bad), Err(error), "{bad:?}");
    }
    // The longest one fits, also when every byte is encoded.
    let longest = mail(&"/".repeat(998));
    assert_eq!(Origin::from_uri(&longest.uri()), Ok(longest));
}

#[test]
fn a_kind_of_a_newer_app_is_kept() {
    let uri = "meeting:2026-12-24/7?x=1";
    let mut d = with_task(1, None);
    d.edit(id(2), &[Edit::set("origin", Value::Str(uri.into()))], at(2))
        .unwrap();
    let t = task(&d);
    assert!(matches!(&t.origin, Some(Origin::Other(u)) if u.as_str() == uri));
    assert!(!t.read_only());
    let text = to_vtodo(&t);
    assert!(!text.contains("\r\nURL"), "only a mail is a URL: {text}");
    let mut other = device(2);
    import(&mut other, &text);
    assert_eq!(stored(&other), Some(Value::Str(uri.into())));
    // A part of a mail is not the mail.
    assert!(matches!(
        Origin::from_uri("mid:a@example.org/part1"),
        Ok(Origin::Other(_))
    ));
}

/// The value may come from any device or file. What an app may open is `Mail` alone.
#[test]
fn a_foreign_value_is_checked_on_reading() {
    let mut d = with_task(1, None);
    for uri in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "https://example.org/",
    ] {
        d.edit(id(2), &[Edit::set("origin", Value::Str(uri.into()))], at(2))
            .unwrap();
        assert!(
            matches!(task(&d).origin, Some(Origin::Other(_))),
            "{uri} is never a mail"
        );
    }
    let long = format!("x:{}", "a".repeat(3000));
    let long_mail = format!("mid:{}", "a".repeat(999));
    for bad in [
        "",
        "no uri",
        "mid:",
        "mid:%",
        "mid:%zz",
        "mid:%ff",
        "mid:a%0d%0ab",
        "mid:a%20b",
        "mid:%E2%80%AEa",
        "java script:x",
        "1x:y",
        "x:a b",
        "x:<a>",
        "x:\u{202e}a",
        &long,
        &long_mail,
    ] {
        d.edit(id(2), &[Edit::set("origin", Value::Str(bad.into()))], at(3))
            .unwrap();
        assert_eq!(task(&d).origin, None, "{bad:?}");
    }
}

#[test]
fn an_unreadable_value_is_not_lost() {
    for value in [Value::Str("mid:%zz, x".into()), Value::Int(7)] {
        let mut d = with_task(1, None);
        d.edit(id(2), &[Edit::set("origin", value.clone())], at(2))
            .unwrap();
        let t = task(&d);
        assert_eq!((t.origin.as_ref(), t.read_only()), (None, false));
        assert_eq!(t.extra.get("origin"), Some(&value));
        let text = to_vtodo(&t);
        let mut other = device(2);
        import(&mut other, &text);
        assert_eq!(stored(&other).as_ref(), Some(&value));
        assert!(!import(&mut d, &text), "nothing changed");
        // The app can still replace it.
        assert!(set(&mut d, Some(mail("a@example.org"))));
        assert_eq!(task(&d).extra.len(), 0);
    }
}

#[test]
fn the_origin_survives_vtodo_both_ways() {
    let mut d = with_task(1, Some(mail("one/2@example.org")));
    let text = to_vtodo(&task(&d));
    assert!(text.contains(&format!("\r\nX-HIVE-FIELD-ORIGIN;VALUE=TEXT:{MAIL}\r\n")));
    assert!(text.contains(&format!("\r\nURL:{MAIL}\r\n")), "{text}");
    let read = from_vtodo(&text).unwrap();
    assert_eq!(read.origin, Some(task(&d).origin));
    assert_eq!((read.foreign.len(), read.extra.len()), (0, 0));
    assert!(!import(&mut d, &text), "nothing changed");
    let mut other = device(2);
    import(&mut other, &text);
    assert_eq!(task(&other).origin, task(&d).origin);
    // A long one is folded and still whole.
    let long = mail(&"/ü".repeat(300));
    let text = to_vtodo(&task(&with_task(3, Some(long.clone()))));
    assert!(text.split("\r\n").all(|l| l.len() <= 75));
    assert_eq!(from_vtodo(&text).unwrap().origin, Some(Some(long)));
}

#[test]
fn only_an_explicit_line_removes_the_origin() {
    let origin = Some(mail("one/2@example.org"));
    let mut d = with_task(1, origin.clone());
    let line = format!("X-HIVE-FIELD-ORIGIN;VALUE=TEXT:{MAIL}\r\n");
    let url = format!("URL:{MAIL}\r\n");
    let text = to_vtodo(&task(&d));
    // Another program drops what it does not know: one of the two, or both.
    for without in [
        text.replace(&line, ""),
        text.replace(&url, ""),
        text.replace(&line, "").replace(&url, ""),
    ] {
        assert!(!import(&mut d, &without));
        assert_eq!(task(&d).origin, origin);
    }
    // An export of the task without its origin does not say so either.
    let mut cleared = with_task(1, origin.clone());
    set(&mut cleared, None);
    let silent = to_vtodo(&task(&cleared));
    assert!(!silent.contains("ORIGIN") && !silent.contains("URL"));
    import(&mut d, &silent);
    assert_eq!(task(&d).origin, origin);
    // The explicit line does.
    let explicit = silent.replace(
        "END:VTODO",
        "X-HIVE-FIELD-ORIGIN;X-HIVE-NULL=TRUE:\r\nEND:VTODO",
    );
    assert!(import(&mut d, &explicit));
    assert_eq!((task(&d).origin, stored(&d)), (None, Some(Value::Null)));
    assert!(!import(&mut d, &explicit), "already gone");
}

#[test]
fn a_url_of_another_program_is_the_origin_only_for_a_mail() {
    let base = to_vtodo(&task(&with_task(1, None)));
    let with = |line: &str| base.replace("END:VTODO", &format!("{line}\r\nEND:VTODO"));
    let mut d = device(2);
    import(&mut d, &with("URL;VALUE=URI:mid:one%2F2@example.org"));
    assert_eq!(task(&d).origin, Some(mail("one/2@example.org")));
    assert_eq!(task(&d).ical_extra, Vec::<String>::new());

    let web = "URL:https://example.org/x";
    let mut d = device(3);
    import(&mut d, &with(web));
    assert_eq!(
        (task(&d).origin, task(&d).ical_extra),
        (None, vec![web.to_owned()])
    );
    // The task's own URL stays the only one when it gets an origin.
    set(&mut d, Some(mail("one/2@example.org")));
    let text = to_vtodo(&task(&d));
    assert_eq!(text.matches("\r\nURL").count(), 1);
    assert!(text.contains(web) && text.contains("X-HIVE-FIELD-ORIGIN"));
    assert!(!import(&mut d, &text));
}

/// v0.7.0 writes the field as one it does not know, and keeps our `URL` among the foreign lines.
#[test]
fn what_v0_7_0_makes_of_a_vtodo_is_read() {
    let mut d = with_task(1, Some(mail("one/2@example.org")));
    let old_extra = Edit::set("ical_extra", Value::Str(format!("PRIORITY:1\nURL:{MAIL}")));
    d.edit(id(2), &[old_extra], at(3)).unwrap();
    assert_eq!(task(&d).ical_extra, ["PRIORITY:1"]);
    let text = to_vtodo(&task(&d));
    assert_eq!(text.matches(MAIL).count(), 2, "field and one URL: {text}");
    assert!(!import(&mut d, &text), "nothing changed");
    // As v0.7.0 exports the same document: the URL first or last, the field in its own form.
    let mut other = device(2);
    import(&mut other, &text);
    assert_eq!(task(&other).origin, task(&d).origin);
    assert_eq!(task(&other).ical_extra, ["PRIORITY:1"]);
    // Removed means removed: the kept URL does not bring it back.
    set(&mut d, None);
    let text = to_vtodo(&task(&d));
    assert!(!text.contains("mid:"), "{text}");
    assert!(text.contains("PRIORITY:1"));
}

/// Made with this version, then title and notes changed by the released v0.7.0.
#[test]
fn a_document_v0_7_0_changed_still_has_its_origin() {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/schema-1/task-origin-changed-by-0.7.0.bin"
    ))
    .unwrap();
    let mut d = device(3);
    d.apply_snapshot(&Space::Local, id(2), &bytes)
        .unwrap()
        .unwrap();
    let t = task(&d);
    assert_eq!(
        (t.title.as_str(), t.notes.as_str()),
        ("Changed by 0.7.0", "Soon. Or later.")
    );
    assert_eq!(t.origin, Some(mail("one/2@example.org")));
    assert_eq!((t.read_only(), t.extra.len()), (false, 0));
}

#[test]
fn a_mail_without_a_message_id_has_a_fingerprint() {
    let hex = "0123456789abcdef".repeat(4);
    let print = Origin::MailFingerprint(MailFingerprint::new(&hex).unwrap());
    assert_eq!(print.uri(), format!("mail-sha256:{hex}"));
    let mut d = with_task(1, Some(print.clone()));
    assert_eq!(task(&d).origin, Some(print.clone()));
    let text = to_vtodo(&task(&d));
    assert!(!text.contains("\r\nURL:"), "no other program can follow it");
    assert!(!import(&mut d, &text));
    let mut other = device(2);
    import(&mut other, &text);
    assert_eq!(task(&other).origin, Some(print));
    let bad = [
        String::new(),
        hex[1..].to_owned(),
        hex.to_uppercase(),
        format!("{hex}0"),
    ];
    for bad in bad {
        assert!(MailFingerprint::new(&bad).is_err());
        assert!(Origin::from_uri(&format!("mail-sha256:{bad}")).is_err());
    }
}

#[test]
fn a_mail_nobody_can_find_again_is_still_a_mail() {
    let d = with_task(1, Some(Origin::MailUnlinked));
    assert_eq!(stored(&d), Some(Value::Str("mail-unlinked:unknown".into())));
    assert_eq!(task(&d).origin, Some(Origin::MailUnlinked));
    let other = Origin::from_uri("mail-unlinked:other").unwrap();
    assert!(matches!(other, Origin::Other(_)), "a form of a newer app");
}
