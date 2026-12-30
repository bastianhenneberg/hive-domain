//! Task types as data: which fields a type adds, what it requires, its own stages.
//!
//! Two types are built in: the plain task (no type) and `mail`. Everything else is a document,
//! one per type and space. A document may also extend a built-in type; it can add and tighten
//! rules there, never loosen them.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use hive_record::id::IdKey;
use hive_record::text::check_line;
use hive_sync::doc::{DocStore, DocView, Edit, Replica, Value};
use hive_sync::envelope::{ChangeHash, DocumentId, OutboxStore, Seal, Space};
use jiff::Timestamp;

use crate::fields::{KIND_TYPE, UPDATED_AT};
use crate::ids::{check_space, type_id};
use crate::setters::setters;
use crate::task::{TaskError, any_value, ms, stored_value, write};
use crate::{Currency, FieldKind, Key, SCHEMA_MAJOR, Status};

const NAME_MAX: usize = 100;
pub(crate) const KEY: &str = "key";
const NAME: &str = "name";
const RULE: &str = "rule";
const ORDER: &str = "order";
const DELETED_AT: &str = "deleted_at";

/// The key of the plain task. Never stored in a task; weights use it.
pub(crate) const PLAIN: &str = "task";
/// The built-in type of a task made from a mail.
pub(crate) const MAIL: &str = "mail";

/// What a type says about a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rule {
    /// It must be filled in.
    Required,
    /// It must be empty.
    Forbidden,
}

impl Rule {
    fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Forbidden => "forbidden",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        [Self::Required, Self::Forbidden]
            .into_iter()
            .find(|r| r.as_str() == key)
    }
}

/// A field every task has and a type may have a rule for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum CoreField {
    /// Where the task came from.
    Origin,
    /// Due date.
    Due,
    /// Priority.
    Priority,
    /// The task it is a subtask of.
    Parent,
}

impl CoreField {
    /// Every one of them.
    pub const ALL: [Self; 4] = [Self::Origin, Self::Due, Self::Priority, Self::Parent];

    /// The name of the document field.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Origin => crate::fields::ORIGIN,
            Self::Due => crate::fields::DUE,
            Self::Priority => crate::fields::PRIORITY,
            Self::Parent => crate::fields::PARENT_ID,
        }
    }
}

impl fmt::Display for CoreField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An entry of a choice field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChoiceOption {
    /// What people read.
    pub name: String,
    /// Position.
    pub order: i64,
    /// Taken away: stored values stay readable, new ones are refused.
    pub removed: bool,
}

impl ChoiceOption {
    /// An entry with a name.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    setters!(value order: i64, value removed: bool);
}

/// A field a type adds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FieldDef {
    /// What it holds. `None` only in a document that tightens the rule of a built-in field.
    pub kind: Option<FieldKind>,
    /// What people read. Empty for a built-in field: the app names it by its key.
    pub name: String,
    /// Required, forbidden or neither.
    pub rule: Option<Rule>,
    /// Position.
    pub order: i64,
    /// The currency an amount starts with.
    pub currency: Option<Currency>,
    /// The URI scheme a reference must have; `None` = any.
    pub target: Option<Key>,
    /// The entries of a choice field.
    pub options: BTreeMap<Key, ChoiceOption>,
    /// Taken away: stored values stay readable, new ones are refused.
    pub removed: bool,
}

impl FieldDef {
    /// A field without rules.
    #[must_use]
    pub fn new(kind: FieldKind, name: impl Into<String>) -> Self {
        Self {
            kind: Some(kind),
            name: name.into(),
            ..Self::default()
        }
    }

    setters!(
        some rule: Rule,
        value order: i64,
        some currency: Currency,
        some target: Key,
        value removed: bool,
    );

    /// Add an entry of a choice field.
    #[must_use]
    pub fn option(mut self, key: Key, option: ChoiceOption) -> Self {
        self.options.insert(key, option);
        self
    }
}

/// A stage of its own between open and done. Setting it sets the status it stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct StageDef {
    /// What people read.
    pub name: String,
    /// Position.
    pub order: i64,
    /// What it means to everything that knows no stages.
    pub status: Status,
    /// Taken away.
    pub removed: bool,
}

impl StageDef {
    /// A stage that stands for a status.
    #[must_use]
    pub fn new(name: impl Into<String>, status: Status) -> Self {
        Self {
            name: name.into(),
            order: 0,
            status,
            removed: false,
        }
    }

    setters!(value order: i64, value removed: bool);
}

/// A task type.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TypeDef {
    /// Its key, as tasks name it.
    pub key: Key,
    /// What people read. Empty for a built-in type: the app names it by its key.
    pub name: String,
    /// Rules for the fields every task has.
    pub core: BTreeMap<CoreField, Rule>,
    /// Its own fields.
    pub fields: BTreeMap<Key, FieldDef>,
    /// Its own stages.
    pub stages: BTreeMap<Key, StageDef>,
    /// If not empty, only these factors count for the urgency of such a task.
    pub counts: BTreeSet<Key>,
    /// Taken away: its tasks stay readable, no task can become one.
    pub removed: bool,
}

impl TypeDef {
    /// A type without fields and rules.
    #[must_use]
    pub fn new(key: Key, name: impl Into<String>) -> Self {
        Self {
            key,
            name: name.into(),
            core: BTreeMap::new(),
            fields: BTreeMap::new(),
            stages: BTreeMap::new(),
            counts: BTreeSet::new(),
            removed: false,
        }
    }

    setters!(value removed: bool);

    /// Add a rule for a field every task has.
    #[must_use]
    pub fn core(mut self, field: CoreField, rule: Rule) -> Self {
        self.core.insert(field, rule);
        self
    }

    /// Add a field.
    #[must_use]
    pub fn field(mut self, key: Key, field: FieldDef) -> Self {
        self.fields.insert(key, field);
        self
    }

    /// Add a stage.
    #[must_use]
    pub fn stage(mut self, key: Key, stage: StageDef) -> Self {
        self.stages.insert(key, stage);
        self
    }

    /// Let only this factor count, and the others named like this.
    #[must_use]
    pub fn counting(mut self, factor: Key) -> Self {
        self.counts.insert(factor);
        self
    }

    /// The built-in type for a task made from a mail.
    ///
    /// The mail's own words (subject, sender) are foreign text: whoever fills them in takes out
    /// control and format characters first.
    fn mail() -> Self {
        let mut mail = Self::new(Key::fixed(MAIL), "");
        mail.core.insert(CoreField::Origin, Rule::Required);
        let fields = [
            ("account", FieldKind::Text),
            ("subject", FieldKind::Text),
            ("from_name", FieldKind::Text),
            ("from_address", FieldKind::Text),
            ("sent_at", FieldKind::Date),
        ];
        for ((key, kind), order) in fields.into_iter().zip(0..) {
            let field = FieldDef {
                order,
                ..FieldDef::new(kind, "")
            };
            mail.fields.insert(Key::fixed(key), field);
        }
        mail
    }
}

/// The types in force for the tasks of one space: the built-in ones and what documents add,
/// lowest level first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Types(BTreeMap<Key, TypeDef>);

impl Default for Types {
    fn default() -> Self {
        Self::standard()
    }
}

impl Types {
    /// Only the built-in types.
    #[must_use]
    pub fn standard() -> Self {
        let mail = TypeDef::mail();
        Self(BTreeMap::from([(mail.key.clone(), mail)]))
    }

    /// Add the definitions of the next higher level.
    ///
    /// It adds types and fields and tightens rules. It loosens nothing: a rule of a lower level
    /// stays, and so does the kind of a field. A built-in key this version does not know is left
    /// out, so its tasks are only shown.
    #[must_use]
    pub fn with<'a>(mut self, level: impl IntoIterator<Item = &'a TypeDef>) -> Self {
        for def in level {
            match self.0.get_mut(&def.key) {
                Some(known) => extend(known, def),
                None if def.key.is_own() => {
                    self.0.insert(def.key.clone(), def.clone());
                }
                None => {}
            }
        }
        self
    }

    /// A type.
    #[must_use]
    pub fn get(&self, key: &Key) -> Option<&TypeDef> {
        self.0.get(key)
    }

    /// Every type, by key.
    pub fn iter(&self) -> impl Iterator<Item = &TypeDef> {
        self.0.values()
    }
}

fn extend(known: &mut TypeDef, def: &TypeDef) {
    let own = known.key.is_own();
    if !def.name.is_empty() {
        known.name.clone_from(&def.name);
    }
    for (&field, &rule) in &def.core {
        known.core.entry(field).or_insert(rule);
    }
    for (key, field) in &def.fields {
        match known.fields.get_mut(key) {
            Some(below) => {
                below.rule = below.rule.or(field.rule);
                for (option, entry) in &field.options {
                    below
                        .options
                        .entry(option.clone())
                        .or_insert_with(|| entry.clone());
                }
                below.removed |= own && field.removed;
            }
            None if own || key.is_own() => {
                known.fields.insert(key.clone(), field.clone());
            }
            None => {}
        }
    }
    for (key, stage) in &def.stages {
        if own || key.is_own() {
            known
                .stages
                .entry(key.clone())
                .or_insert_with(|| stage.clone());
        }
    }
    if known.counts.is_empty() {
        known.counts.clone_from(&def.counts);
    }
    known.removed |= own && def.removed;
}

/// Why a type cannot be saved.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TypeError {
    /// A key a person makes must start with `x_`.
    #[error("{0} is not an own key: it must start with x_")]
    NotOwn(Key),
    /// A built-in type or field cannot be taken away.
    #[error("{0} is built in and stays")]
    BuiltIn(Key),
    /// The rule of a built-in type is weaker or other than before.
    #[error("the rule of {0} is built in and cannot be changed")]
    RuleFixed(String),
    /// A field has no kind, or one this version does not know.
    #[error("field {0} has no known kind")]
    NoKind(Key),
    /// The kind of an existing field.
    #[error("the kind of field {0} cannot be changed; make a new field")]
    KindFixed(Key),
    /// Only a choice field has entries.
    #[error("field {0} is no choice and has no entries")]
    NoChoice(Key),
    /// A stage needs a status this version knows.
    #[error("stage {0} has no known status")]
    NoStatus(Key),
    /// A name is empty, longer than 100 characters, or has control or format characters.
    #[error("the name of {0} is one line of 1 to 100 characters")]
    Name(Key),
}

/// A type as its document has it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TypeDoc {
    /// Id of the document.
    pub id: DocumentId,
    /// The space, and with it the level: the person's own, or a team's.
    pub space: Space,
    /// The definition.
    pub def: TypeDef,
    /// Schema major.
    pub schema: i64,
    /// Fields this version does not know, and known ones in a form it cannot read.
    pub extra: BTreeMap<String, Value>,
}

/// Read a type from its document.
///
/// # Errors
/// [`TaskError::WrongKind`], also without a valid key; sync errors.
pub fn load_type<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    id: DocumentId,
) -> Result<TypeDoc, TaskError> {
    read_type(&replica.view(id)?)
}

fn read_type(view: &DocView) -> Result<TypeDoc, TaskError> {
    let wrong = || TaskError::WrongKind(view.id(), KIND_TYPE);
    let text = |field: &str| {
        view.value(field)
            .and_then(|v| v.as_str().map(str::to_owned))
    };
    if text(hive_sync::doc::KIND_FIELD).as_deref() != Some(KIND_TYPE) {
        return Err(wrong());
    }
    let key = text(KEY)
        .and_then(|k| Key::new(&k).ok())
        .ok_or_else(wrong)?;
    let mut def = TypeDef::new(key, "");
    let mut extra = BTreeMap::new();
    for field in view.fields() {
        let value = any_value(view, &field);
        if value != Value::Null && read_part(&mut def, &field, &value).is_none() {
            extra.insert(field, value);
        }
    }
    Ok(TypeDoc {
        id: view.id(),
        space: view.space().clone(),
        def,
        schema: hive_record::schema_of(view),
        extra,
    })
}

/// Put one stored field into the definition; `None` when this version does not know it.
fn read_part(def: &mut TypeDef, field: &str, value: &Value) -> Option<()> {
    let text = || value.as_str().map(str::to_owned);
    let key = |k: &str| Key::new(k).ok();
    let path: Vec<&str> = field.split('/').collect();
    match *path.as_slice() {
        [hive_sync::doc::KIND_FIELD | KEY] => {}
        [hive_sync::doc::SCHEMA_FIELD | UPDATED_AT] => {
            value.as_int()?;
        }
        [NAME] => def.name = text()?,
        [DELETED_AT] => def.removed = true,
        ["core", core] => {
            let core = CoreField::ALL.into_iter().find(|c| c.as_str() == core)?;
            def.core.insert(core, Rule::from_key(value.as_str()?)?);
        }
        ["counts", factor] => {
            if value.as_bool()? {
                def.counts.insert(key(factor)?);
            }
        }
        ["field", field, "option", option, part] => {
            let field = def.fields.entry(key(field)?).or_default();
            let option = field.options.entry(key(option)?).or_default();
            match part {
                NAME => option.name = text()?,
                ORDER => option.order = value.as_int()?,
                DELETED_AT => option.removed = true,
                _ => return None,
            }
        }
        ["field", field, part] => {
            let field = def.fields.entry(key(field)?).or_default();
            match part {
                "kind" => field.kind = Some(FieldKind::from_key(value.as_str()?)),
                NAME => field.name = text()?,
                RULE => field.rule = Some(Rule::from_key(value.as_str()?)?),
                ORDER => field.order = value.as_int()?,
                "currency" => field.currency = Some(value.as_str()?.parse().ok()?),
                "target" => field.target = Some(key(value.as_str()?)?),
                DELETED_AT => field.removed = true,
                _ => return None,
            }
        }
        ["stage", stage, part] => {
            let stage = def
                .stages
                .entry(key(stage)?)
                .or_insert_with(|| StageDef::new("", Status::Open));
            match part {
                NAME => stage.name = text()?,
                ORDER => stage.order = value.as_int()?,
                "status" => stage.status = Status::from_key(value.as_str()?),
                DELETED_AT => stage.removed = true,
                _ => return None,
            }
        }
        _ => return None,
    }
    Some(())
}

/// Every type the documents of a space define, for [`Types::with`].
///
/// Opens every document of the space. Whoever keeps an index of documents by kind reads those of
/// types with [`load_type`] instead, and keeps the result until one of them changes.
///
/// # Errors
/// [`TaskError`] when the store or a document fails.
pub fn load_types<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    space: &Space,
) -> Result<Vec<TypeDef>, TaskError> {
    let ids = replica
        .store()
        .documents(space)
        .map_err(hive_sync::doc::SyncError::from)?;
    let mut types = Vec::new();
    for id in ids {
        match load_type(replica, id) {
            Ok(doc) => types.push(doc.def),
            Err(TaskError::WrongKind(..)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(types)
}

/// Make a type in a space, or change it: bring its document to `def`. `None` when nothing
/// differs. `id_key` is the key of the space.
///
/// To change one, change what [`load_type`] read. Fields, entries and stages `def` leaves out
/// stay as they are. To take one away set `removed`; nothing is ever deleted, so the values
/// tasks have stay readable. Without `removed` it is back. Rules and counting factors `def`
/// leaves out are taken back.
///
/// What a newer app wrote and this version cannot read ([`TypeDoc::extra`]) stays until `def`
/// says something else in its place. Only what `def` changes is checked, so a type with a field
/// of a kind of a newer app can still be renamed.
///
/// # Errors
/// [`TaskError::Type`], [`TaskError::ReadOnly`], [`TaskError::WrongSpace`] with the key of
/// another space, sync errors.
pub fn save_type<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    space: &Space,
    id_key: &IdKey,
    def: &TypeDef,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    let id = type_id(id_key, &def.key);
    let view = if replica.exists(id)? {
        let view = replica.view(id)?;
        check_space(&view, space)?;
        Some(view)
    } else {
        None
    };
    let current = view.as_ref().map(read_type).transpose()?;
    let standard = Types::standard();
    let built_in = standard.get(&def.key);
    check_type(def, current.as_ref().map(|c| &c.def), built_in)?;
    let before: BTreeMap<String, Value> = current
        .iter()
        .flat_map(|c| parts(&c.def, built_in, at))
        .collect();
    // This version cannot read what is there, and `def` says nothing else.
    let unread = |field: &str, value: &Value| {
        current
            .as_ref()
            .is_some_and(|c| c.extra.contains_key(field))
            && before.get(field) == Some(value)
    };
    let no_longer_counts = current
        .iter()
        .flat_map(|c| c.def.counts.difference(&def.counts))
        .map(|factor| (counts_field(factor), Value::Bool(false)));
    // Only what differs from an empty field: two devices that make the same type offline then
    // have as little as possible to disagree on.
    let edits: Vec<Edit> = parts(def, built_in, at)
        .into_iter()
        .chain(no_longer_counts)
        .filter_map(|(field, value)| {
            let stored = view.as_ref().and_then(|v| stored_value(v, &field));
            let is_text = view.as_ref().is_some_and(|v| v.is_text(&field));
            let gone = field.ends_with(DELETED_AT);
            match (&stored, &value) {
                (None, Value::Null) => None,
                // Taken away already: the first time stays.
                (Some(old), Value::Int(_)) if gone && *old != Value::Null => None,
                // A long text that says the same.
                (Some(old), _) if is_text && *old == value => None,
                _ if unread(&field, &value) => None,
                _ => Some(Edit::set(field, value)),
            }
        })
        .collect();
    if view.is_some() {
        return write(replica, id, edits, at);
    }
    let mut edits = edits;
    edits.push(Edit::set(UPDATED_AT, ms(at)));
    Ok(Some(replica.create(
        space,
        KIND_TYPE,
        SCHEMA_MAJOR,
        id,
        &edits,
        at,
    )?))
}

/// Whether `def` may be saved over `current`. What is as before is not looked at: it may be from
/// a newer app that knows more.
fn check_type(
    def: &TypeDef,
    current: Option<&TypeDef>,
    built_in: Option<&TypeDef>,
) -> Result<(), TypeError> {
    let was_removed = current.is_some_and(|c| c.removed);
    match built_in {
        None => {
            check_own(&def.key)?;
            check_name(&def.key, &def.name, current.map(|c| &c.name))?;
        }
        Some(_) if def.removed && !was_removed => {
            return Err(TypeError::BuiltIn(def.key.clone()));
        }
        Some(built_in) => {
            for (field, rule) in &built_in.core {
                let new = def.core.get(field);
                let before = current.and_then(|c| c.core.get(field));
                if new.is_some_and(|r| r != rule) && new != before {
                    return Err(TypeError::RuleFixed(field.to_string()));
                }
            }
        }
    }
    for (key, field) in &def.fields {
        let before = current.and_then(|c| c.fields.get(key));
        if before == Some(field) {
            continue;
        }
        if let Some(below) = built_in.and_then(|t| t.fields.get(key)) {
            check_built_in_field(key, field, before, below)?;
            continue;
        }
        if built_in.is_some() {
            check_own(key)?;
        }
        check_field_def(key, field, before)?;
    }
    for (key, stage) in &def.stages {
        let before = current.and_then(|c| c.stages.get(key));
        if before == Some(stage) {
            continue;
        }
        if built_in.is_some() {
            check_own(key)?;
        }
        check_name(key, &stage.name, before.map(|b| &b.name))?;
        if !stage.status.is_known() && before.is_none_or(|b| b.status != stage.status) {
            return Err(TypeError::NoStatus(key.clone()));
        }
    }
    Ok(())
}

fn check_own(key: &Key) -> Result<(), TypeError> {
    if key.is_own() {
        Ok(())
    } else {
        Err(TypeError::NotOwn(key.clone()))
    }
}

fn check_name(key: &Key, name: &String, before: Option<&String>) -> Result<(), TypeError> {
    let fits = !name.trim().is_empty() && check_line(name, NAME_MAX).is_ok();
    if fits || before == Some(name) {
        Ok(())
    } else {
        Err(TypeError::Name(key.clone()))
    }
}

/// A field of a built-in type: its rule can be tightened, the rest is as it is.
fn check_built_in_field(
    key: &Key,
    field: &FieldDef,
    before: Option<&FieldDef>,
    below: &FieldDef,
) -> Result<(), TypeError> {
    if field.removed && before.is_none_or(|b| !b.removed) {
        return Err(TypeError::BuiltIn(key.clone()));
    }
    let new_kind = field.kind.is_some() && before.is_none_or(|b| b.kind != field.kind);
    if new_kind && field.kind != below.kind {
        return Err(TypeError::KindFixed(key.clone()));
    }
    let new_rule = field.rule.is_some() && before.is_none_or(|b| b.rule != field.rule);
    if new_rule && below.rule.is_some() && field.rule != below.rule {
        return Err(TypeError::RuleFixed(key.to_string()));
    }
    Ok(())
}

fn check_field_def(
    key: &Key,
    field: &FieldDef,
    before: Option<&FieldDef>,
) -> Result<(), TypeError> {
    check_name(key, &field.name, before.map(|b| &b.name))?;
    let known = field.kind.as_ref().filter(|k| k.is_known());
    match before.map(|b| &b.kind) {
        Some(kind) if *kind == field.kind => {}
        Some(Some(_)) => return Err(TypeError::KindFixed(key.clone())),
        _ if known.is_some() => {}
        _ => return Err(TypeError::NoKind(key.clone())),
    }
    let no_choice = known.is_some_and(|k| *k != FieldKind::Choice);
    for (option, entry) in &field.options {
        let before = before.and_then(|b| b.options.get(option));
        if before == Some(entry) {
            continue;
        }
        if no_choice {
            return Err(TypeError::NoChoice(key.clone()));
        }
        check_name(option, &entry.name, before.map(|b| &b.name))?;
    }
    Ok(())
}

fn counts_field(factor: &Key) -> String {
    format!("counts/{factor}")
}

/// The stored fields of a definition, empty ones as null.
fn parts(def: &TypeDef, built_in: Option<&TypeDef>, at: Timestamp) -> Vec<(String, Value)> {
    fn text(value: Option<&str>) -> Value {
        value
            .filter(|v| !v.is_empty())
            .map_or(Value::Null, |v| Value::Str(v.to_owned()))
    }
    let gone = |removed: bool| if removed { ms(at) } else { Value::Null };
    let mut out = vec![
        (KEY.to_owned(), text(Some(def.key.as_str()))),
        (NAME.to_owned(), text(Some(&def.name))),
        (DELETED_AT.to_owned(), gone(def.removed)),
    ];
    for core in CoreField::ALL {
        let rule = def.core.get(&core).map(|r| r.as_str());
        out.push((format!("core/{core}"), text(rule)));
    }
    for factor in &def.counts {
        out.push((counts_field(factor), Value::Bool(true)));
    }
    for (key, field) in &def.fields {
        let path = format!("field/{key}");
        out.push((format!("{path}/{RULE}"), text(field.rule.map(Rule::as_str))));
        if built_in.is_some_and(|t| t.fields.contains_key(key)) {
            continue;
        }
        let kind = field.kind.as_ref().map(FieldKind::as_str);
        let currency = field.currency.map(|c| c.to_string());
        out.extend([
            (format!("{path}/kind"), text(kind)),
            (format!("{path}/{NAME}"), text(Some(&field.name))),
            (format!("{path}/{ORDER}"), Value::Int(field.order)),
            (format!("{path}/currency"), text(currency.as_deref())),
            (
                format!("{path}/target"),
                text(field.target.as_ref().map(Key::as_str)),
            ),
            (format!("{path}/{DELETED_AT}"), gone(field.removed)),
        ]);
        for (option, entry) in &field.options {
            let path = format!("{path}/option/{option}");
            out.extend([
                (format!("{path}/{NAME}"), text(Some(&entry.name))),
                (format!("{path}/{ORDER}"), Value::Int(entry.order)),
                (format!("{path}/{DELETED_AT}"), gone(entry.removed)),
            ]);
        }
    }
    for (key, stage) in &def.stages {
        let path = format!("stage/{key}");
        out.extend([
            (format!("{path}/{NAME}"), text(Some(&stage.name))),
            (format!("{path}/{ORDER}"), Value::Int(stage.order)),
            (format!("{path}/status"), text(Some(stage.status.as_str()))),
            (format!("{path}/{DELETED_AT}"), gone(stage.removed)),
        ]);
    }
    out
}
