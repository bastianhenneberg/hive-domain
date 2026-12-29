use std::collections::{BTreeMap, BTreeSet};

use hive_sync::envelope::Space;
use hive_tasks::{
    ChoiceOption, CoreField, Due, FieldDef, FieldKind, FieldName, FieldValue, InvalidKey, Key,
    NewTask, Origin, Problem, Refusal, Rule, StageDef, Status, TaskError, TaskPatch, TypeDef,
    TypeError, Types, create_task, load_types, problems, save_type,
};
use proptest::prelude::*;

use crate::{Device, at, change, device, id, key, mail, new_task, refused, task, with_task};

/// A bill: amount required, a choice, stages on the way.
pub(crate) fn bill() -> TypeDef {
    let mut bill = TypeDef::new(key("x_bill"), "Bill");
    let amount = FieldDef {
        rule: Some(Rule::Required),
        currency: Some("EUR".parse().unwrap()),
        ..FieldDef::new(FieldKind::Amount, "Amount")
    };
    let mut color = FieldDef::new(FieldKind::Choice, "Color");
    for name in ["Blue", "Red"] {
        let option = ChoiceOption {
            name: name.into(),
            ..ChoiceOption::default()
        };
        color.options.insert(key(&name.to_lowercase()), option);
    }
    bill.fields = BTreeMap::from([(key("amount"), amount), (key("color"), color)]);
    for (stage, status) in [("checked", Status::InProgress), ("sent", Status::Waiting)] {
        let stage_def = StageDef {
            name: stage.into(),
            order: 0,
            status,
            removed: false,
        };
        bill.stages.insert(key(stage), stage_def);
    }
    bill
}

pub(crate) fn euros(minor: i64) -> FieldValue {
    FieldValue::Amount {
        minor,
        currency: "EUR".parse().unwrap(),
    }
}

pub(crate) fn to_type(of_type: Option<&str>) -> TaskPatch {
    TaskPatch {
        type_key: Some(of_type.map(key)),
        ..TaskPatch::default()
    }
}

pub(crate) fn with_value(field: &str, value: Option<FieldValue>) -> TaskPatch {
    TaskPatch {
        data: BTreeMap::from([(key(field), value)]),
        ..TaskPatch::default()
    }
}

fn in_force(d: &Device) -> Types {
    Types::standard().with(&load_types(d, &Space::Local).unwrap())
}

fn save(d: &mut Device, def: &TypeDef, s: i64) -> bool {
    save_type(d, &Space::Local, def, at(s)).unwrap().is_some()
}

fn not_saved(d: &mut Device, def: &TypeDef) -> TypeError {
    match save_type(d, &Space::Local, def, at(900)) {
        Err(TaskError::Type(why)) => why,
        other => panic!("saved: {other:?}"),
    }
}

/// A device with the type and a bill of 100 EUR.
pub(crate) fn with_bill(actor: u8) -> (Device, Types) {
    let mut d = with_task(actor);
    assert!(save(&mut d, &bill(), 2));
    let types = in_force(&d);
    let patch = TaskPatch {
        type_key: to_type(Some("x_bill")).type_key,
        ..with_value("amount", Some(euros(10_000)))
    };
    assert!(change(&mut d, &patch, &types, 3));
    (d, types)
}

fn problem(found: Problem) -> Refusal {
    Refusal::Problems(BTreeSet::from([found]))
}

#[test]
fn a_key_has_one_form() {
    for good in ["a", "x_bill", "a1_b2_c3", &"a".repeat(40)] {
        assert_eq!(Key::new(good).unwrap().as_str(), good);
    }
    for bad in [
        "",
        "_a",
        "a_",
        "a__b",
        "A",
        "ä",
        "a-b",
        "a/b",
        "a b",
        &"a".repeat(41),
    ] {
        assert_eq!(Key::new(bad), Err(InvalidKey), "{bad}");
    }
    assert!(key("x_bill").is_own());
    assert!(!key("xbill").is_own() && !key("x").is_own());
    for def in Types::standard().iter() {
        for built_in in std::iter::once(&def.key).chain(def.fields.keys()) {
            assert_eq!(Key::new(built_in.as_str()).as_ref(), Ok(built_in));
            assert!(!built_in.is_own());
        }
    }
}

#[test]
fn a_saved_type_reads_back_as_it_was() {
    let mut d = device(1);
    let mut def = bill();
    def.core.insert(CoreField::Due, Rule::Required);
    def.core.insert(CoreField::Parent, Rule::Forbidden);
    def.counts.insert(key("priority"));
    let reference = FieldDef {
        target: Some(key("contact")),
        order: 3,
        ..FieldDef::new(FieldKind::Reference, "Customer")
    };
    def.fields.insert(key("customer"), reference);
    assert!(save(&mut d, &def, 1));
    assert_eq!(
        load_types(&d, &Space::Local).unwrap(),
        std::slice::from_ref(&def)
    );
    assert!(!save(&mut d, &def, 2), "the same again changes nothing");
    // What is left out stays; a rule is taken back.
    let mut part = TypeDef::new(def.key.clone(), "Invoice");
    part.counts.clone_from(&def.counts);
    assert!(save(&mut d, &part, 3));
    let now = load_types(&d, &Space::Local).unwrap().remove(0);
    assert_eq!((now.name.as_str(), now.core.len()), ("Invoice", 0));
    assert_eq!((now.fields, now.stages), (def.fields, def.stages));
}

#[test]
fn keys_of_this_package_are_not_for_people() {
    let mut d = device(1);
    let foreign = TypeDef::new(key("bill"), "Bill");
    assert_eq!(not_saved(&mut d, &foreign), TypeError::NotOwn(key("bill")));
    let mut mail = TypeDef::new(key("mail"), "");
    let project = FieldDef::new(FieldKind::Text, "Project");
    mail.fields.insert(key("project"), project.clone());
    assert_eq!(not_saved(&mut d, &mail), TypeError::NotOwn(key("project")));
    mail.fields = BTreeMap::from([(key("x_project"), project)]);
    assert!(save(&mut d, &mail, 1));
    let types = in_force(&d);
    let mail = types.get(&key("mail")).unwrap();
    assert!(mail.fields.contains_key(&key("x_project")));
    assert!(mail.fields.contains_key(&key("account")));
}

#[test]
fn a_type_that_makes_no_sense_is_refused() {
    let mut d = device(1);
    let with = |edit: &dyn Fn(&mut TypeDef)| {
        let mut def = bill();
        edit(&mut def);
        def
    };
    let field = |def: &mut TypeDef, field| {
        def.fields.insert(key("f"), field);
    };
    for (def, why) in [
        (
            with(&|t| t.name = " ".into()),
            TypeError::Name(key("x_bill")),
        ),
        (
            with(&|t| t.name = "a\u{202e}b".into()),
            TypeError::Name(key("x_bill")),
        ),
        (
            with(&|t| field(t, FieldDef::new(FieldKind::Unknown("map".into()), "F"))),
            TypeError::NoKind(key("f")),
        ),
        (
            with(&|t| {
                let options = BTreeMap::from([(key("a"), ChoiceOption::default())]);
                let text = FieldDef::new(FieldKind::Text, "F");
                field(t, FieldDef { options, ..text });
            }),
            TypeError::NoChoice(key("f")),
        ),
        (
            with(&|t| {
                t.stages.get_mut(&key("sent")).unwrap().status = Status::Unknown("x".into());
            }),
            TypeError::NoStatus(key("sent")),
        ),
    ] {
        assert_eq!(not_saved(&mut d, &def), why);
    }
    assert!(save(&mut d, &bill(), 1));
    let other_kind =
        with(&|t| t.fields.get_mut(&key("amount")).unwrap().kind = Some(FieldKind::Text));
    assert_eq!(
        not_saved(&mut d, &other_kind),
        TypeError::KindFixed(key("amount"))
    );
}

#[test]
fn every_kind_of_value_reads_back() {
    let mut d = with_task(1);
    let mut def = TypeDef::new(key("x_all"), "All");
    let values = [
        ("text", FieldValue::Text("Q4: ä".into())),
        ("number", FieldValue::Number("-012.50".parse().unwrap())),
        ("yes", FieldValue::YesNo(false)),
        ("day", FieldValue::Date("2027-01-04".parse().unwrap())),
        ("time", FieldValue::Duration(5400)),
        ("choice", FieldValue::Choice(key("a"))),
        ("money", euros(-12_345)),
        ("link", FieldValue::Reference(mail())),
    ];
    for (name, value) in &values {
        let mut field = FieldDef::new(value.kind(), *name);
        if value.kind() == FieldKind::Choice {
            let option = ChoiceOption {
                name: "A".into(),
                ..ChoiceOption::default()
            };
            field.options.insert(key("a"), option);
        }
        def.fields.insert(key(name), field);
    }
    save(&mut d, &def, 2);
    let types = in_force(&d);
    let patch = TaskPatch {
        type_key: Some(Some(key("x_all"))),
        data: values
            .iter()
            .map(|(name, value)| (key(name), Some(value.clone())))
            .collect(),
        ..TaskPatch::default()
    };
    assert!(change(&mut d, &patch, &types, 3));
    let t = task(&d);
    for (name, value) in values {
        assert_eq!(t.field(&key(name), &types), Some(value), "{name}");
    }
    let stored = &t.data[&key("x_all")];
    assert_eq!(stored[&key("number")], crate::text("-12.5"));
    assert_eq!(stored[&key("money")], crate::text("-12345 EUR"));
    assert_eq!((problems(&t, &types).len(), t.extra.len()), (0, 0));
}

#[test]
fn a_value_must_fit_its_field() {
    let (mut d, types) = with_bill(1);
    let text = |s: &str| Some(FieldValue::Text(s.into()));
    for (patch, why) in [
        (
            with_value("amount", text("100")),
            problem(Problem::WrongKind(key("amount"))),
        ),
        (
            with_value("nothing", text("a")),
            Refusal::NoSuchField(key("nothing")),
        ),
        (
            with_value("nothing", None),
            Refusal::NoSuchField(key("nothing")),
        ),
        (
            with_value("color", Some(FieldValue::Choice(key("green")))),
            problem(Problem::NoSuchEntry(key("color"), key("green"))),
        ),
        (
            with_value("amount", None),
            problem(Problem::Missing(FieldName::Own(key("amount")))),
        ),
    ] {
        assert_eq!(refused(&mut d, &patch, &types), why);
    }
    for (bad, kind) in [
        (FieldValue::Text("two\nlines".into()), FieldKind::Text),
        (FieldValue::Duration(-1), FieldKind::Duration),
        (FieldValue::Text(String::new()), FieldKind::Text),
    ] {
        assert!(bad.check().is_err());
        assert_eq!(FieldValue::read(&kind, &bad.to_value()), None);
    }
}

#[test]
fn a_mail_task_has_an_origin() {
    let types = Types::standard();
    let missing = || problem(Problem::Missing(FieldName::Core(CoreField::Origin)));
    let mut d = with_task(1);
    assert_eq!(refused(&mut d, &to_type(Some("mail")), &types), missing());
    let new = NewTask {
        type_key: Some(key("mail")),
        ..new_task(5)
    };
    match create_task(&mut d, &new, &types, at(5)) {
        Err(TaskError::Refused(why)) => assert_eq!(why, missing()),
        other => panic!("{other:?}"),
    }
    assert!(!d.exists(id(5)).unwrap());
    let with_origin = TaskPatch {
        origin: Some(Some(mail())),
        ..to_type(Some("mail"))
    };
    assert!(change(&mut d, &with_origin, &types, 6));
    let without = TaskPatch {
        origin: Some(None),
        ..TaskPatch::default()
    };
    assert_eq!(refused(&mut d, &without, &types), missing());
    // Its own fields are all optional.
    let subject = with_value("subject", Some(FieldValue::Text("Hello".into())));
    assert!(change(&mut d, &subject, &types, 7));
}

#[test]
fn origin_and_data_survive_a_change_of_type() {
    let (mut d, types) = with_bill(1);
    let origin = TaskPatch {
        origin: Some(Some(mail())),
        stage: Some(Some(key("sent"))),
        ..TaskPatch::default()
    };
    change(&mut d, &origin, &types, 4);
    for other in [Some("mail"), None, Some("task")] {
        assert!(change(&mut d, &to_type(other), &types, 5) || other == Some("task"));
        let t = task(&d);
        assert_eq!(t.origin, Some(mail()));
        assert_eq!(
            t.type_key.as_ref().map(Key::as_str),
            other.filter(|k| *k != "task")
        );
        assert_eq!(t.field(&key("amount"), &types), None);
    }
    assert!(change(&mut d, &to_type(Some("x_bill")), &types, 6));
    let t = task(&d);
    assert_eq!(t.field(&key("amount"), &types), Some(euros(10_000)));
    assert_eq!(t.stage(&types), Some(&key("sent")));
}

#[test]
fn a_level_adds_and_tightens_but_never_loosens() {
    let mut tight = TypeDef::new(key("mail"), "");
    tight.core.insert(CoreField::Due, Rule::Required);
    let account = FieldDef {
        rule: Some(Rule::Required),
        ..FieldDef::default()
    };
    tight.fields.insert(key("account"), account);
    let mut loose = TypeDef::new(key("mail"), "Letter");
    loose.core.insert(CoreField::Origin, Rule::Forbidden);
    loose.core.insert(CoreField::Due, Rule::Forbidden);
    loose.removed = true;
    let other_kind = FieldDef::new(FieldKind::Number, "Account");
    loose.fields.insert(key("account"), other_kind);
    // Three levels: built in, one between, the person.
    let types = Types::standard().with([&tight]).with([&loose]);
    let mail = types.get(&key("mail")).unwrap();
    assert_eq!(mail.core[&CoreField::Origin], Rule::Required);
    assert_eq!(mail.core[&CoreField::Due], Rule::Required);
    let account = &mail.fields[&key("account")];
    assert_eq!(account.rule, Some(Rule::Required));
    assert_eq!(account.kind, Some(FieldKind::Text));
    assert!(!mail.removed);
    let mut d = device(1);
    loose.removed = false;
    loose.fields.clear();
    assert!(matches!(not_saved(&mut d, &loose), TypeError::RuleFixed(f) if f == "origin"));
    loose.core.clear();
    loose.removed = true;
    assert_eq!(not_saved(&mut d, &loose), TypeError::BuiltIn(key("mail")));
    assert!(save(&mut d, &tight, 1));
    assert_eq!(in_force(&d), Types::standard().with([&tight]));
}

#[test]
fn a_removed_field_stays_readable() {
    let (mut d, types) = with_bill(1);
    let blue = with_value("color", Some(FieldValue::Choice(key("blue"))));
    change(&mut d, &blue, &types, 4);
    let mut def = bill();
    def.fields.get_mut(&key("amount")).unwrap().removed = true;
    let color = def.fields.get_mut(&key("color")).unwrap();
    color.options.get_mut(&key("blue")).unwrap().removed = true;
    assert!(save(&mut d, &def, 5));
    let types = in_force(&d);
    let t = task(&d);
    assert_eq!(t.field(&key("amount"), &types), Some(euros(10_000)));
    assert_eq!(
        types.get(&key("x_bill")).unwrap().fields[&key("amount")].name,
        "Amount"
    );
    let more = with_value("amount", Some(euros(1)));
    assert_eq!(
        refused(&mut d, &more, &types),
        Refusal::RemovedField(key("amount"))
    );
    // An entry that is gone may stay, but not be chosen again.
    let title = TaskPatch {
        title: Some("Paid".into()),
        ..TaskPatch::default()
    };
    assert!(change(&mut d, &title, &types, 6));
    assert!(
        change(&mut d, &with_value("amount", None), &types, 7),
        "clearing is allowed"
    );
    assert!(change(&mut d, &with_value("color", None), &types, 8));
    assert_eq!(
        refused(&mut d, &blue, &types),
        problem(Problem::NoSuchEntry(key("color"), key("blue")))
    );
    // Back again.
    assert!(save(&mut d, &bill(), 9));
    let types = in_force(&d);
    let amount = with_value("amount", Some(euros(1)));
    assert!(change(&mut d, &amount, &types, 10));
}

#[test]
fn a_removed_type_keeps_its_tasks() {
    let (mut d, _) = with_bill(1);
    let removed = TypeDef {
        removed: true,
        ..bill()
    };
    assert!(save(&mut d, &removed, 4));
    let types = in_force(&d);
    let done = TaskPatch {
        done: Some(true),
        ..TaskPatch::default()
    };
    assert!(change(&mut d, &done, &types, 5));
    assert_eq!(task(&d).field(&key("amount"), &types), Some(euros(10_000)));
    assert!(problems(&task(&d), &types).contains(&Problem::RemovedType(key("x_bill"))));
    assert!(change(&mut d, &to_type(None), &types, 6));
    let why = refused(&mut d, &to_type(Some("x_bill")), &types);
    assert_eq!(why, problem(Problem::RemovedType(key("x_bill"))));
}

#[test]
fn a_type_nobody_here_knows_is_shown_and_its_task_still_works() {
    let (mut d, _) = with_bill(1);
    let types = Types::standard();
    let t = task(&d);
    assert_eq!(t.type_key, Some(key("x_bill")));
    assert_eq!(
        t.data[&key("x_bill")][&key("amount")],
        crate::text("10000 EUR")
    );
    assert_eq!(
        problems(&t, &types),
        BTreeSet::from([Problem::UnknownType(key("x_bill"))])
    );
    let edit = TaskPatch {
        title: Some("Bread".into()),
        status: Some(Status::Done),
        ..TaskPatch::default()
    };
    assert!(change(&mut d, &edit, &types, 5));
    assert_eq!(
        refused(&mut d, &with_value("amount", None), &types),
        Refusal::NoSuchField(key("amount"))
    );
    assert_eq!(
        refused(&mut d, &to_type(Some("x_other")), &types),
        problem(Problem::UnknownType(key("x_other")))
    );
    assert_eq!(task(&d).data, t.data);
}

#[test]
fn a_stage_brings_its_status() {
    let (mut d, types) = with_bill(1);
    let stage = |s: &str| TaskPatch {
        stage: Some(Some(key(s))),
        ..TaskPatch::default()
    };
    assert!(change(&mut d, &stage("sent"), &types, 4));
    let t = task(&d);
    assert_eq!(
        (t.stage(&types), &t.status),
        (Some(&key("sent")), &Status::Waiting)
    );
    // An old app ticks it off: the status counts, the stage is over.
    crate::raw(&mut d, "done", hive_sync::doc::Value::Bool(true), 5);
    let t = task(&d);
    assert_eq!((t.stage(&types), &t.status), (None, &Status::Done));
    assert!(change(&mut d, &stage("checked"), &types, 6));
    let other = TaskPatch {
        status: Some(Status::Waiting),
        ..TaskPatch::default()
    };
    assert!(change(&mut d, &other, &types, 7));
    assert_eq!(task(&d).stages.len(), 0);
    let both = TaskPatch {
        status: Some(Status::Done),
        ..stage("sent")
    };
    assert_eq!(refused(&mut d, &both, &types), Refusal::TwoStates);
    assert_eq!(
        refused(&mut d, &stage("lost"), &types),
        Refusal::NoSuchStage(key("lost"))
    );
}

#[test]
fn an_incomplete_task_can_still_be_finished() {
    let (mut d, types) = with_bill(1);
    // The sync brought it here without its amount.
    crate::raw(&mut d, "data/x_bill/amount", hive_sync::doc::Value::Null, 4);
    let missing = Problem::Missing(FieldName::Own(key("amount")));
    assert_eq!(problems(&task(&d), &types), BTreeSet::from([missing]));
    let done = TaskPatch {
        done: Some(true),
        due: Some(Some(Due::Date("2027-01-04".parse().unwrap()))),
        ..TaskPatch::default()
    };
    assert!(change(&mut d, &done, &types, 5));
    let green = with_value("color", Some(FieldValue::Choice(key("green"))));
    assert_eq!(
        refused(&mut d, &green, &types),
        problem(Problem::NoSuchEntry(key("color"), key("green"))),
        "only what the change makes worse"
    );
}

#[test]
fn a_reference_points_to_the_right_kind_of_thing() {
    let mut d = with_task(1);
    let mut def = TypeDef::new(key("x_call"), "Call");
    let whom = FieldDef {
        target: Some(key("contact")),
        ..FieldDef::new(FieldKind::Reference, "Whom")
    };
    def.fields.insert(key("whom"), whom);
    save(&mut d, &def, 2);
    let types = in_force(&d);
    change(&mut d, &to_type(Some("x_call")), &types, 3);
    let to = |uri: &str| {
        let uri = Origin::from_uri(uri).unwrap();
        with_value("whom", Some(FieldValue::Reference(uri)))
    };
    assert!(change(&mut d, &to("contact:42"), &types, 4));
    assert_eq!(
        refused(&mut d, &to("mid:a@example.org"), &types),
        problem(Problem::WrongTarget(key("whom"), key("contact")))
    );
}

proptest! {
    /// A number has one written form, whatever zeros it is typed with.
    #[test]
    fn a_number_has_one_form(
        negative in any::<bool>(),
        whole in 0_u64..1_000_000_000_000,
        part in "[0-9]{0,8}",
        zeros in 0_usize..4,
    ) {
        let sign = if negative { "-" } else { "" };
        let dot = if part.is_empty() { "" } else { "." };
        let padding = "0".repeat(zeros);
        let typed = format!("{sign}{padding}{whole}{dot}{part}");
        let value = FieldValue::Number(typed.parse().unwrap());
        let stored = value.to_value();
        prop_assert_eq!(FieldValue::read(&FieldKind::Number, &stored), Some(value));
        let text = stored.as_str().unwrap();
        prop_assert_eq!(text.parse::<f64>().unwrap().abs().to_bits(), typed.parse::<f64>().unwrap().abs().to_bits());
        prop_assert!(!text.starts_with("-0") || text.starts_with("-0."));
        prop_assert!(!text.contains('.') || !text.ends_with('0'));
    }
}

#[test]
fn what_is_no_number_is_refused() {
    for bad in [
        "",
        "-",
        ".",
        "1.",
        ".5",
        "1,5",
        "+1",
        "1e3",
        "--1",
        "1.2.3",
        "NaN",
        &"1".repeat(31),
    ] {
        assert!(bad.parse::<hive_tasks::Decimal>().is_err(), "{bad}");
    }
}
