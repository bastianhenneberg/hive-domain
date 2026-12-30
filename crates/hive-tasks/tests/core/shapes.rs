//! Fields in a form this version does not expect: a long text, a list or a map where a value
//! belongs, or a value of another kind. They stay to be seen, and nothing is lost.

use automerge::transaction::Transactable;
use automerge::{AutoCommit, ObjType, ROOT, ScalarValue};
use hive_sync::doc::{DocView, Edit, Rekey, Value};
use hive_sync::envelope::{DocumentId, Space};
use hive_tasks::{
    CoreField, Origin, Priority, Rule, SettingsPatch, TaskPatch, TaskRekey, TypeDef, TypeDoc,
    Types, from_vtodo, load_type, problems, save_type, settings_id, to_vtodo, type_id,
    update_settings,
};

use crate::ical::{content, import};
use crate::settings::weight;
use crate::{Device, KEY, TASK, at, change, device, id, key, mail, raw, task, text};

const URI: &str = "mid:a@example.org";

#[derive(Clone, Copy, Debug)]
enum Shape {
    LongText(&'static str),
    List,
    Map,
    Float,
}

const OBJECTS: [Shape; 3] = [Shape::LongText(URI), Shape::List, Shape::Map];

impl Shape {
    /// What `extra` shows of it.
    fn shown(self) -> Value {
        match self {
            Self::LongText(s) => text(s),
            _ => Value::Unsupported,
        }
    }
}

/// Write a field as another app might, past our own API.
fn put(d: &mut Device, doc: DocumentId, field: &str, shape: Shape) {
    let mut raw = AutoCommit::load(&d.snapshot(doc).unwrap()).unwrap();
    match shape {
        Shape::LongText(s) => {
            let object = raw.put_object(ROOT, field, ObjType::Text).unwrap();
            raw.splice_text(&object, 0, 0, s).unwrap();
        }
        Shape::List => {
            let object = raw.put_object(ROOT, field, ObjType::List).unwrap();
            raw.insert(&object, 0, URI).unwrap();
        }
        Shape::Map => {
            let object = raw.put_object(ROOT, field, ObjType::Map).unwrap();
            raw.put(&object, "uri", URI).unwrap();
        }
        Shape::Float => raw.put(ROOT, field, ScalarValue::F64(1.5)).unwrap(),
    }
    d.apply_snapshot(&Space::Local, doc, &raw.save()).unwrap();
}

/// A device with a task that has nothing but one field in some form.
fn with(field: &str, shape: Shape) -> Device {
    let mut d = crate::with_task(1);
    put(&mut d, id(TASK), field, shape);
    d
}

fn view(d: &Device) -> DocView {
    d.view(id(TASK)).unwrap()
}

/// Whether the field is there and holds a list or a map.
fn is_object(d: &Device, field: &str) -> bool {
    let view = view(d);
    view.fields().iter().any(|f| f == field) && view.value(field).is_none() && !view.is_text(field)
}

fn keeps_the_origin(shape: Shape) {
    let t = task(&with("origin", shape));
    assert_eq!(t.origin, None);
    assert_eq!(t.extra.get("origin"), Some(&shape.shown()));
    assert_eq!((t.extra.len(), t.read_only()), (1, false));
}

#[test]
fn an_origin_that_is_a_long_text_stays_to_be_seen() {
    keeps_the_origin(Shape::LongText(URI));
}

#[test]
fn an_origin_that_is_a_list_stays_to_be_seen() {
    keeps_the_origin(Shape::List);
}

#[test]
fn an_origin_that_is_a_map_stays_to_be_seen() {
    keeps_the_origin(Shape::Map);
}

/// Every field a task is known to have but its kind, without which it is no task.
const KNOWN: [&str; 22] = [
    "schema",
    "title",
    "notes",
    "list_id",
    "sort_key",
    "due",
    "origin",
    "done",
    "status",
    "priority",
    "completed_at",
    "parent_id",
    "type",
    "wait_until",
    "scheduled",
    "until",
    "rrule",
    "deleted_at",
    "deleted_by",
    "created_at",
    "updated_at",
    "ical_extra",
];

#[test]
fn no_known_field_vanishes_as_a_long_text_a_list_or_a_map() {
    for field in KNOWN {
        for shape in OBJECTS {
            let t = task(&with(field, shape));
            if let ("notes", Shape::LongText(notes)) = (field, shape) {
                assert_eq!((t.notes.as_str(), t.extra.len()), (notes, 0));
                continue;
            }
            let extra: Vec<_> = t.extra.into_iter().collect();
            assert_eq!(extra, [(field.to_owned(), shape.shown())], "{shape:?}");
        }
    }
}

#[test]
fn no_known_field_vanishes_as_a_value_of_another_kind() {
    for field in KNOWN {
        let mut wrong = vec![Value::Unsupported];
        // A yes or no belongs in `done`, a number in what is a time or the schema.
        if field != "done" {
            wrong.push(Value::Bool(true));
        }
        if !(field.ends_with("_at") || field == "schema") {
            wrong.push(Value::Int(7));
        }
        if matches!(field, "due" | "list_id" | "notes" | "done" | "created_at") {
            wrong.push(text("?!"));
        }
        for value in wrong {
            let mut d = crate::with_task(1);
            if value == Value::Unsupported {
                put(&mut d, id(TASK), field, Shape::Float);
            } else {
                raw(&mut d, field, value.clone(), 2);
            }
            assert_eq!(task(&d).extra.get(field), Some(&value), "{field}");
        }
    }
}

#[test]
fn a_kept_line_does_not_speak_for_a_field_that_is_there() {
    let mut d = with("priority", Shape::LongText("low"));
    raw(&mut d, "ical_extra", text("PRIORITY:1"), 2);
    let t = task(&d);
    assert_eq!(
        (t.priority, t.extra["priority"].clone()),
        (None, text("low"))
    );
    assert_eq!(t.ical_extra, ["PRIORITY:1"]);
    // An empty field still leaves the word to the line.
    raw(&mut d, "priority", Value::Null, 3);
    assert_eq!(task(&d).priority, Some(Priority::Urgent));
}

#[test]
fn a_mail_task_with_an_origin_it_cannot_read_does_not_lack_one() {
    for shape in OBJECTS {
        let mut d = with("origin", shape);
        raw(&mut d, "type", text("mail"), 2);
        let found = problems(&task(&d), &Types::standard());
        assert!(found.is_empty(), "{shape:?}: {found:?}");
    }
}

#[test]
fn such_a_field_stays_until_the_app_says_something_else() {
    let types = Types::standard();
    let empty = |field: &str| match field {
        "origin" => TaskPatch::default().origin(None),
        "priority" => TaskPatch::default().priority(None),
        "type" => TaskPatch::default().type_key(None),
        "parent_id" => TaskPatch::default().parent_id(None),
        "until" => TaskPatch::default().until(None),
        "rrule" => TaskPatch::default().rrule(None),
        _ => TaskPatch::default().due(None),
    };
    let fields = [
        "origin",
        "priority",
        "type",
        "parent_id",
        "until",
        "rrule",
        "due",
    ];
    for field in fields {
        let mut d = with(field, Shape::Map);
        assert!(change(
            &mut d,
            &TaskPatch::default().title("New"),
            &types,
            2
        ));
        assert!(
            is_object(&d, field),
            "{field} is not touched by a new title"
        );
        assert!(change(&mut d, &empty(field), &types, 3), "{field}");
        assert_eq!(view(&d).value(field), Some(Value::Null));
        assert_eq!(task(&d).extra.len(), 0);
    }
    // Opened again, a task has no date of completion, whatever its form.
    let mut d = with("completed_at", Shape::Map);
    raw(&mut d, "done", Value::Bool(true), 2);
    assert!(change(&mut d, &TaskPatch::default().done(false), &types, 3));
    assert_eq!(view(&d).value("completed_at"), Some(Value::Null));
    let mut d = with("origin", Shape::List);
    assert!(change(
        &mut d,
        &TaskPatch::default().origin(Some(mail())),
        &types,
        2
    ));
    assert_eq!((task(&d).origin, task(&d).extra.len()), (Some(mail()), 0));
}

#[test]
fn an_origin_that_is_a_long_text_survives_vtodo() {
    for origin in [URI, "MID:a%40example.org", "?!"] {
        let mut d = with("origin", Shape::LongText(origin));
        let ical = to_vtodo(&task(&d));
        assert!(ical.contains(&format!("\r\nX-HIVE-FIELD-ORIGIN;VALUE=TEXT:{origin}\r\n")));
        assert!(!import(&mut d, &ical, 5), "{origin}: nothing changed");
        assert!(view(&d).is_text("origin"));
        // On another device it is a value, read like any other.
        let mut other = device(2);
        import(&mut other, &ical, 6);
        let t = task(&other);
        assert_eq!(t.origin, Origin::from_uri(origin).ok());
        assert_eq!(t.origin.is_none(), t.extra.contains_key("origin"));
    }
}

#[test]
fn the_explicit_line_removes_an_origin_in_any_form() {
    for shape in OBJECTS {
        let mut d = with("origin", shape);
        let silent = to_vtodo(&task(&crate::with_task(3)));
        import(&mut d, &silent, 5);
        assert!(
            task(&d).extra.contains_key("origin"),
            "not said, not removed"
        );
        let line = "X-HIVE-FIELD-ORIGIN;X-HIVE-NULL=TRUE:\r\nEND:VTODO";
        assert!(import(&mut d, &silent.replace("END:VTODO", line), 6));
        assert_eq!(view(&d).value("origin"), Some(Value::Null), "{shape:?}");
    }
}

#[test]
fn an_export_can_be_read_and_says_nothing_new_whatever_form_a_field_has() {
    for field in KNOWN {
        for shape in [
            Shape::LongText("waiting"),
            Shape::List,
            Shape::Map,
            Shape::Float,
        ] {
            let mut d = with(field, shape);
            let before = content(task(&d));
            let ical = to_vtodo(&task(&d));
            assert!(from_vtodo(&ical).is_ok(), "{field} {shape:?}: {ical}");
            // Without a list there is no new task.
            if field != "list_id" {
                import(&mut device(2), &ical, 5);
            }
            assert!(
                !import(&mut d, &ical, 6),
                "{field} {shape:?}: nothing changed"
            );
            assert_eq!(content(task(&d)), before);
        }
    }
}

fn bill(d: &Device) -> TypeDoc {
    load_type(d, type_id(&KEY, &key("x_bill"))).unwrap()
}

fn with_type(def: &TypeDef) -> Device {
    let mut d = device(1);
    save_type(&mut d, &Space::Local, &KEY, def, at(1)).unwrap();
    d
}

#[test]
fn a_type_shows_a_schema_and_a_time_it_cannot_read() {
    let mut d = with_type(&TypeDef::new(key("x_bill"), "Bill"));
    assert_eq!(bill(&d).extra.len(), 0);
    let doc = bill(&d).id;
    for field in ["schema", "updated_at"] {
        put(&mut d, doc, field, Shape::Map);
        assert_eq!(bill(&d).extra.get(field), Some(&Value::Unsupported));
    }
}

#[test]
fn what_a_type_has_as_a_long_text_can_be_taken_back() {
    let def = TypeDef::new(key("x_bill"), "Bill");
    let mut d = with_type(&def);
    let doc = bill(&d).id;
    put(&mut d, doc, "name", Shape::LongText("Bill"));
    put(&mut d, doc, "core/due", Shape::LongText("required"));
    put(&mut d, doc, "deleted_at", Shape::Map);
    let read = bill(&d).def;
    let strict = def.clone().core(CoreField::Due, Rule::Required);
    assert_eq!(read, strict.removed(true));
    let mut save = |def| save_type(&mut d, &Space::Local, &KEY, def, at(5)).unwrap();
    assert_eq!(save(&read), None, "the same");
    assert!(save(&def).is_some());
    assert_eq!(bill(&d).def, def);
}

/// The edits of a task when one document gets another id.
fn moved(d: &Device, from: DocumentId, to: DocumentId) -> Vec<Edit> {
    let rekey = TaskRekey::new(&KEY);
    rekey.rewrite(&view(d), &[(from, to)].into()).unwrap()
}

#[test]
fn a_reference_that_is_a_long_text_follows_its_document() {
    let uri = |n| format!("contact:{}", id(n));
    let old: &'static str = uri(3).leak();
    let mut d = with("data/x_bill/customer", Shape::LongText(old));
    put(&mut d, id(TASK), "origin", Shape::LongText(old));
    let edits = moved(&d, id(3), id(4));
    d.edit(id(TASK), &edits, at(5)).unwrap();
    for field in ["data/x_bill/customer", "origin"] {
        assert_eq!(view(&d).text(field), Some(uri(4)), "{field}");
    }
}

#[test]
fn a_dependency_in_a_form_it_cannot_read_is_not_lost_on_the_move() {
    let old = format!("depends/{}", id(3));
    for shape in [Shape::Float, Shape::Map, Shape::LongText("yes")] {
        let mut d = with(&old, shape);
        assert_eq!(moved(&d, id(3), id(4)), [], "{shape:?}");
        // One it can read moves on.
        raw(&mut d, &old, Value::Bool(true), 5);
        let edits = moved(&d, id(3), id(4));
        d.edit(id(TASK), &edits, at(6)).unwrap();
        assert_eq!(task(&d).depends_on, [id(4)].into());
    }
}

#[test]
fn a_weight_in_any_form_goes_back_to_the_level_below() {
    let high = |to| SettingsPatch::default().weight("priority/high", to);
    for shape in OBJECTS {
        let mut d = device(1);
        let set =
            |d: &mut Device, patch| update_settings(d, &Space::Local, &KEY, &patch, at(2)).unwrap();
        set(&mut d, high(Some(weight(6500))));
        put(&mut d, settings_id(&KEY), "weight/priority/high", shape);
        assert!(set(&mut d, high(None)).is_some(), "{shape:?}");
        let stored = d.view(settings_id(&KEY)).unwrap();
        assert_eq!(stored.value("weight/priority/high"), Some(Value::Null));
    }
}
