//! What a type demands of a task, and what a change is refused for.

use std::collections::BTreeSet;
use std::fmt;

use hive_sync::doc::Value;

use crate::{CoreField, FieldValue, Key, Rule, Task, TypeDef, Types, ValueError};

/// A field, of every task or of its type.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum FieldName {
    /// One every task has.
    Core(CoreField),
    /// One of the type.
    Own(Key),
}

impl fmt::Display for FieldName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(field) => field.fmt(f),
            Self::Own(key) => key.fmt(f),
        }
    }
}

/// Something about a task that does not fit its type. It can be there without a mistake: two
/// devices changed the task or the type at the same time.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, thiserror::Error)]
#[non_exhaustive]
pub enum Problem {
    /// The type is not defined here (yet), or by a newer app.
    #[error("the type {0} is not known")]
    UnknownType(Key),
    /// The type was taken away.
    #[error("the type {0} was removed")]
    RemovedType(Key),
    /// A required field is empty.
    #[error("{0} is required")]
    Missing(FieldName),
    /// A forbidden field is filled in.
    #[error("{0} is not allowed for this type")]
    Forbidden(FieldName),
    /// The value is none of the field's kind.
    #[error("the value of {0} does not fit its kind")]
    WrongKind(Key),
    /// The choice has no such entry, or it was taken away.
    #[error("{0} has no entry {1}")]
    NoSuchEntry(Key, Key),
    /// The reference points to another kind of thing.
    #[error("{0} refers to something else than {1}")]
    WrongTarget(Key, Key),
}

/// Why a change is refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// The task would not fit its type afterwards. Problems it had before do not count.
    #[error("{}", .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "))]
    Problems(BTreeSet<Problem>),
    /// The type has no such field.
    #[error("there is no field {0}")]
    NoSuchField(Key),
    /// The field was taken away: its value can only be cleared.
    #[error("the field {0} was removed")]
    RemovedField(Key),
    /// The value cannot be stored.
    #[error("{0}: {1}")]
    Value(Key, ValueError),
    /// The type has no such stage, or it was taken away.
    #[error("there is no stage {0}")]
    NoSuchStage(Key),
    /// `status` with `done`, or with a stage that stands for another status.
    #[error("the change names two different states")]
    TwoStates,
    /// A status or priority this version does not know.
    #[error("{0} is not known to this version")]
    UnknownKey(String),
    /// A task cannot be its own subtask, also not by way of others.
    #[error("a task cannot be under itself")]
    Circle,
    /// The parent is in another space.
    #[error("a subtask is in the space of its task")]
    OtherSpace,
    /// A task cannot wait for itself, also not by way of others. Finished tasks and those in the
    /// trash count here: they hold up nobody now, but opened again they would close the circle.
    #[error("a task cannot wait for itself")]
    WaitsForItself,
    /// The task to wait for is in another space.
    #[error("a task waits only for tasks of its own space")]
    WaitsElsewhere,
    /// Not a rule like `FREQ=WEEKLY`.
    #[error("not a recurrence rule")]
    Rule,
}

/// What does not fit the type of a task, to show it. Empty for a plain task.
#[must_use]
pub fn problems(task: &Task, types: &Types) -> BTreeSet<Problem> {
    let Some(key) = &task.type_key else {
        return BTreeSet::new();
    };
    let Some(def) = types.get(key) else {
        return BTreeSet::from([Problem::UnknownType(key.clone())]);
    };
    let mut found = BTreeSet::new();
    if def.removed {
        found.insert(Problem::RemovedType(key.clone()));
    }
    let core = def
        .core
        .iter()
        .map(|(&field, &rule)| (FieldName::Core(field), rule, has_core(task, field)));
    let own = def.fields.iter().filter(|(_, f)| !f.removed);
    let own_rules = own.clone().filter_map(|(key, field)| {
        let filled = value_of(task, def, key).is_some();
        Some((FieldName::Own(key.clone()), field.rule?, filled))
    });
    for (field, rule, filled) in core.chain(own_rules) {
        match rule {
            Rule::Required if !filled => found.insert(Problem::Missing(field)),
            Rule::Forbidden if filled => found.insert(Problem::Forbidden(field)),
            _ => false,
        };
    }
    for (key, field) in own {
        let (Some(value), Some(kind)) = (value_of(task, def, key), &field.kind) else {
            continue;
        };
        match FieldValue::read(kind, value) {
            None if kind.is_known() => {
                found.insert(Problem::WrongKind(key.clone()));
            }
            Some(FieldValue::Choice(entry))
                if field.options.get(&entry).is_none_or(|o| o.removed) =>
            {
                found.insert(Problem::NoSuchEntry(key.clone(), entry));
            }
            Some(FieldValue::Reference(to)) => {
                let uri = to.uri();
                let scheme = uri.split(':').next().unwrap_or_default();
                if let Some(target) = field.target.as_ref().filter(|t| t.as_str() != scheme) {
                    found.insert(Problem::WrongTarget(key.clone(), target.clone()));
                }
            }
            _ => {}
        }
    }
    found
}

fn has_core(task: &Task, field: CoreField) -> bool {
    match field {
        CoreField::Origin => {
            // Also one of a newer app that this version cannot read.
            task.origin.is_some() || task.extra.contains_key(field.as_str())
        }
        CoreField::Due => task.due.is_some(),
        CoreField::Priority => task.priority.is_some(),
        CoreField::Parent => task.parent_id.is_some(),
    }
}

fn value_of<'a>(task: &'a Task, def: &TypeDef, field: &Key) -> Option<&'a Value> {
    task.data.get(&def.key)?.get(field)
}

/// Whether a value may be put into a field of the task's type; `None` clears it.
pub(crate) fn check_field(
    def: Option<&TypeDef>,
    key: &Key,
    value: Option<&FieldValue>,
) -> Result<(), Refusal> {
    let field = def
        .and_then(|d| d.fields.get(key))
        .ok_or_else(|| Refusal::NoSuchField(key.clone()))?;
    let Some(value) = value else { return Ok(()) };
    if field.removed {
        return Err(Refusal::RemovedField(key.clone()));
    }
    if field.kind.as_ref() != Some(&value.kind()) {
        return Err(Refusal::Problems(BTreeSet::from([Problem::WrongKind(
            key.clone(),
        )])));
    }
    value.check().map_err(|e| Refusal::Value(key.clone(), e))
}
