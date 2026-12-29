use hive_sync::doc::Value;
use hive_sync::envelope::Space;
use hive_tasks::{
    Due, FieldValue, Priority, Status, Task, TaskPatch, Types, apply_vtodo, create_task,
    from_vtodo, load_task, to_vtodo,
};
use proptest::prelude::*;

use crate::types::{bill, euros, with_value};
use crate::{Device, TASK, at, change, device, id, key, mail, new_task, task, text, with_task};

pub(crate) fn import(d: &mut Device, ical: &str, s: i64) -> bool {
    apply_vtodo(d, &from_vtodo(ical).unwrap(), &Space::Local, at(s))
        .unwrap()
        .is_some()
}

fn with_lines(ical: &str, lines: &str) -> String {
    ical.replace("END:VTODO", &format!("{lines}\r\nEND:VTODO"))
}

fn without(ical: &str, name: &str) -> String {
    // A long line goes on after a line break and a space.
    ical.replace("\r\n ", "")
        .split_inclusive("\r\n")
        .filter(|l| !l.starts_with(name))
        .collect()
}

/// What a task says, without what only names the document's state.
pub(crate) fn content(mut t: Task) -> Task {
    t.heads.clear();
    t.updated_at = None;
    t
}

pub(crate) fn full() -> (Device, Types) {
    let types = Types::standard().with(&[bill()]);
    let mut d = with_task(1);
    let patch = with_value("amount", Some(euros(500)))
        .priority(Some(Priority::High))
        .parent_id(Some(id(9)))
        .origin(Some(mail()))
        .type_key(Some(key("x_bill")))
        .stage(Some(key("sent")))
        .wait_until(Some("2027-02-01".parse().unwrap()))
        .scheduled(Some("2027-01-20T09:00:00[Europe/Berlin]".parse().unwrap()))
        .until(Some("2027-12-31T23:59:59Z".parse().unwrap()))
        .rrule(Some("FREQ=WEEKLY;BYDAY=MO,TU".into()));
    change(&mut d, &patch, &types, 3);
    (d, types)
}

#[test]
fn everything_survives_the_way_out_and_in() {
    let (mut d, types) = full();
    let ical = to_vtodo(&task(&d));
    for line in [
        "STATUS:NEEDS-ACTION\r\n",
        "PRIORITY:3\r\n",
        &format!("RELATED-TO:{}\r\n", id(9)),
        "DTSTART;TZID=Europe/Berlin:20270120T090000\r\n",
        "RRULE:FREQ=WEEKLY;BYDAY=MO,TU\r\n",
        "X-HIVE-FIELD-DATA--2FX-BILL--2FAMOUNT;VALUE=TEXT:500 EUR\r\n",
    ] {
        assert!(ical.contains(line), "{line} in {ical}");
    }
    let mut other = device(2);
    assert!(import(&mut other, &ical, 50));
    assert_eq!(content(task(&other)), content(task(&d)));
    assert_eq!(task(&other).ical_extra, Vec::<String>::new());
    assert!(!import(&mut d, &ical, 51), "the same again changes nothing");
    let again = to_vtodo(&task(&other));
    assert!(!import(&mut other, &again, 52));
    assert_eq!(
        task(&other).field(&key("amount"), &types),
        Some(FieldValue::Amount {
            minor: 500,
            currency: "EUR".parse().unwrap()
        })
    );
}

#[test]
fn every_status_has_its_word_and_comes_back_exactly() {
    for (status, word) in [
        (Status::Open, "NEEDS-ACTION"),
        (Status::InProgress, "IN-PROCESS"),
        (Status::Waiting, "NEEDS-ACTION"),
        (Status::Done, "COMPLETED"),
        (Status::Cancelled, "CANCELLED"),
    ] {
        let mut d = device(1);
        let new = new_task(TASK).status(status.clone());
        create_task(&mut d, &new, &Types::standard(), at(1)).unwrap();
        let ical = to_vtodo(&task(&d));
        assert!(ical.contains(&format!("STATUS:{word}\r\n")), "{ical}");
        assert_eq!(ical.contains("\r\nCOMPLETED:"), status == Status::Done);
        let mut other = device(2);
        import(&mut other, &ical, 5);
        assert_eq!(content(task(&other)), content(task(&d)));
    }
}

/// Replace this, by that; then this holds.
type Case = (&'static str, &'static str, fn(&Task) -> bool);

#[test]
fn what_another_program_changed_counts() {
    let (d, _) = full();
    let ical = to_vtodo(&task(&d));
    let cases: [Case; 6] = [
        ("PRIORITY:3", "PRIORITY:9", |t| {
            t.priority == Some(Priority::Low)
        }),
        ("PRIORITY:3\r\n", "", |t| t.priority.is_none()),
        ("STATUS:NEEDS-ACTION", "STATUS:IN-PROCESS", |t| {
            t.status == Status::InProgress
        }),
        (
            "STATUS:NEEDS-ACTION",
            "STATUS:COMPLETED\r\nCOMPLETED:20270201T080000Z",
            |t| {
                t.status == Status::Done
                    && t.completed_at
                        .is_some_and(|c| c.as_second() == 1_801_468_800)
            },
        ),
        ("FREQ=WEEKLY;BYDAY=MO,TU\r\nX", "FREQ=DAILY\r\nX", |t| {
            t.rrule.as_deref() == Some("FREQ=DAILY")
        }),
        (
            "DTSTART;TZID=Europe/Berlin:20270120T090000",
            "DTSTART;VALUE=DATE:20270121",
            |t| t.scheduled == Some("2027-01-21".parse::<Due>().unwrap()),
        ),
    ];
    for (from, to, holds) in cases {
        let changed = ical.replace(from, to);
        assert_ne!(changed, ical, "{from}");
        let (mut d, _) = full();
        assert!(import(&mut d, &changed, 60), "{to}");
        assert!(holds(&task(&d)), "{to}: {:?}", task(&d));
        assert!(!import(&mut d, &changed, 61), "{to}");
    }
}

#[test]
fn a_text_that_says_nothing_about_a_field_leaves_it_alone() {
    let (mut d, _) = full();
    let before = content(task(&d));
    let mut ical = to_vtodo(&task(&d));
    for name in [
        "X-HIVE-FIELD",
        "PRIORITY",
        "RELATED-TO",
        "DTSTART",
        "RRULE",
        "URL",
    ] {
        ical = without(&ical, name);
    }
    assert!(!import(&mut d, &ical, 60), "waiting has no word of its own");
    assert_eq!(content(task(&d)), before);
}

#[test]
fn a_property_of_another_program_is_read_and_kept_word_for_word() {
    let types = Types::standard();
    let mut d = with_task(1);
    let foreign = "PRIORITY:4\r\nRELATED-TO;RELTYPE=SIBLING:other\r\nDTSTART;VALUE=DATE:20270120";
    let ical = with_lines(&to_vtodo(&task(&d)), foreign);
    import(&mut d, &ical, 2);
    let t = task(&d);
    assert_eq!(t.priority, Some(Priority::High));
    assert_eq!(t.scheduled, Some("2027-01-20".parse().unwrap()));
    assert_eq!(t.parent_id, None);
    let ical = to_vtodo(&t);
    for line in foreign.split("\r\n") {
        assert_eq!(ical.matches(line).count(), 1, "{line}");
    }
    assert!(!ical.contains("X-HIVE-FIELD-PRIORITY"));
    // Another field changes: the line stays. The priority changes: it goes.
    let same = TaskPatch::default()
        .title("Bread")
        .priority(Some(Priority::High));
    assert!(change(&mut d, &same, &types, 3));
    assert!(to_vtodo(&task(&d)).contains("PRIORITY:4\r\n"));
    let low = TaskPatch::default().priority(Some(Priority::Low));
    assert!(change(&mut d, &low, &types, 4));
    let ical = to_vtodo(&task(&d));
    assert!(ical.contains("PRIORITY:7\r\n") && !ical.contains("PRIORITY:4"));
    assert!(ical.contains("RELATED-TO;RELTYPE=SIBLING:other\r\n"));
}

#[test]
fn a_foreign_date_of_completion_goes_when_the_task_is_opened() {
    let types = Types::standard();
    let mut d = with_task(1);
    let ical = to_vtodo(&task(&d)).replace(
        "STATUS:NEEDS-ACTION",
        "STATUS:COMPLETED\r\nCOMPLETED:20270115T090000Z",
    );
    import(&mut d, &ical, 2);
    assert_eq!(
        task(&d).completed_at,
        Some("2027-01-15T09:00:00Z".parse().unwrap())
    );
    let open = TaskPatch::default().done(false);
    change(&mut d, &open, &types, 3);
    let t = task(&d);
    assert_eq!(
        (t.status.clone(), t.completed_at, t.ical_extra.len()),
        (Status::Open, None, 0)
    );
    assert!(!to_vtodo(&t).contains("COMPLETED"));
}

#[test]
fn a_value_icalendar_has_no_word_for_goes_out_exactly() {
    let mut d = with_task(1);
    crate::raw(&mut d, "priority", text("extreme"), 2);
    crate::raw(&mut d, "status", text("someday"), 3);
    crate::raw(&mut d, "type", Value::Int(7), 4);
    let ical = to_vtodo(&task(&d));
    assert!(!ical.contains("\r\nPRIORITY:"));
    let mut other = device(2);
    import(&mut other, &ical, 5);
    assert_eq!(content(task(&other)), content(task(&d)));
}

#[test]
fn a_new_task_of_another_program_has_what_it_says() {
    let mut d = device(1);
    let ical = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:{}\r\nSUMMARY:Call\r\n\
         STATUS:CANCELLED\r\nPRIORITY:1\r\nRELATED-TO;RELTYPE=PARENT:{}\r\n\
         X-HIVE-LIST-ID:{}\r\nEND:VTODO\r\nEND:VCALENDAR\r\n",
        id(3),
        id(4),
        id(1)
    );
    assert!(import(&mut d, &ical, 5));
    let t = load_task(&d, id(3)).unwrap();
    assert_eq!((&t.status, t.done), (&Status::Cancelled, true));
    assert_eq!(
        (t.priority, t.parent_id),
        (Some(Priority::Urgent), Some(id(4)))
    );
}

proptest! {
    /// Any mix of the new fields goes through a text and back.
    #[test]
    fn any_task_survives_the_round_trip(
        status in prop::sample::select(Status::KNOWN.to_vec()),
        priority in prop::option::of(prop::sample::select(Priority::KNOWN.to_vec())),
        parent in prop::option::of(3_u8..200),
        days in prop::array::uniform3(prop::option::of(0_i64..20_000)),
        rrule in prop::option::of("FREQ=(DAILY|YEARLY)(;BYDAY=(MO|TU),-1FR)?"),
        title in "[ -~äß🐝]{0,40}",
    ) {
        let day = |d: Option<i64>| d.map(|d| {
            let at = at(d * 86_400);
            Due::Utc(jiff::tz::TimeZone::UTC.to_datetime(at))
        });
        let mut new = new_task(TASK).status(status);
        new.title = title;
        new.priority = priority;
        new.parent_id = parent.map(id);
        [new.wait_until, new.scheduled, new.until] = days.map(day);
        new.rrule = rrule;
        let mut d = device(1);
        create_task(&mut d, &new, &Types::standard(), at(1)).unwrap();
        let ical = to_vtodo(&task(&d));
        let mut other = device(2);
        import(&mut other, &ical, 5);
        prop_assert_eq!(content(task(&other)), content(task(&d)));
        prop_assert!(!import(&mut other, &ical, 6));
    }
}

fn next_and_waiting() -> Device {
    let mut d = with_task(1);
    let patch = TaskPatch::default()
        .next(true)
        .depends_on(id(8), true)
        .depends_on(id(9), true);
    change(&mut d, &patch, &Types::standard(), 3);
    d
}

#[test]
fn next_and_the_tasks_to_wait_for_survive_the_way_out_and_in() {
    let mut d = next_and_waiting();
    let ical = to_vtodo(&task(&d));
    let mut other = device(2);
    assert!(import(&mut other, &ical, 5));
    assert_eq!(content(task(&other)), content(task(&d)));
    let t = task(&other);
    assert!(t.next && t.depends_on == [id(8), id(9)].into());
    assert!(!import(&mut d, &ical, 6), "the same again changes nothing");
    assert!(!import(&mut other, &to_vtodo(&t), 7));
    // Taken back here after the export: the older text does not bring it back.
    let back = TaskPatch::default().next(false).depends_on(id(8), false);
    change(&mut d, &back, &Types::standard(), 8);
    assert!(!import(&mut d, &ical, 9));
    assert!(!to_vtodo(&task(&d)).contains("NEXT"));
}

#[test]
fn a_text_without_next_and_dependencies_leaves_them_alone() {
    let mut d = next_and_waiting();
    let before = content(task(&d));
    let ical = without(&to_vtodo(&task(&d)), "X-HIVE-FIELD");
    assert!(!import(&mut d, &ical, 5));
    let renamed = ical.replace("SUMMARY:Milk", "SUMMARY:Bread");
    assert!(import(&mut d, &renamed, 6));
    let mut after = content(task(&d));
    assert_eq!(after.title, "Bread");
    after.title.clone_from(&before.title);
    assert_eq!(after, before);
}
