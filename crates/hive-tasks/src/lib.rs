//! Tasks and task lists as sync documents (`hive-sync`), with VTODO export and import.
//!
//! Every task and every list is its own document. A task points to its list with `list_id`
//! and orders itself with `sort_key`; lists hold no task ids. Deleting sets `deleted_at`, it
//! never removes anything. Concurrent edits of title or due date give a conflict hint
//! ([`conflict_hints`]); all other fields resolve silently (decision F3).
//!
//! What a task can be is data: [`Types`] are the built-in ones and those from documents
//! ([`save_type`]). Reading always works, also for a task that breaks the rules of its type,
//! because two devices can get it there together. Only writing checks, and only refuses what a
//! change makes worse ([`Problem`]).
//!
//! [`Urgency`] ranks tasks, [`marks`] says what is true of one now, [`shown_parents`] puts
//! subtasks under their tasks. All three are computed, never stored.
//!
//! No I/O, no clock: time comes as an argument ([`Now`]).
//!
//! With the feature `tools`, the module `tools` holds what a model may do with tasks.

mod check;
mod fields;
mod ids;
mod key;
mod list;
mod marks;
mod now;
mod origin;
mod settings;
mod standard;
mod status;
mod task;
#[cfg(feature = "tools")]
pub mod tools;
mod tree;
mod types;
mod urgency;
mod value;
mod vtodo;
mod weights;

pub use check::{FieldName, Problem, Refusal, problems};
/// When a task is due: the shared iCalendar time value of `hive-time`, under its task name.
pub use hive_time::TimeValue as Due;
pub use hive_time::TimeZones;
pub use key::{InvalidKey, Key};
pub use list::{
    ListPatch, NewList, TaskList, create_list, delete_list, load_list, restore_list, update_list,
};
pub use marks::{Mark, Relations, marks};
pub use now::Now;
pub use origin::{MailFingerprint, MessageId, Origin, OriginError, OriginUri};
pub use settings::{Settings, SettingsPatch, load_settings, settings_id, update_settings};
pub use status::{Priority, Status};
pub use task::{
    ConflictHint, HintField, NewTask, Task, TaskError, TaskPatch, conflict_hints, create_task,
    delete_task, load_task, move_task, restore_task, update_task,
};
pub use tree::{Node, shown_parents};
pub use types::{
    ChoiceOption, CoreField, FieldDef, Rule, StageDef, TypeDef, TypeDoc, TypeError, Types,
    load_type, load_types, save_type, type_id,
};
pub use urgency::{FactorDef, FactorError, Factors, Levels, Part, Score, Shape, Signals, Urgency};
pub use value::{Currency, Decimal, FieldKind, FieldValue, ValueError};
pub use vtodo::{VTodo, apply_vtodo, from_vtodo, to_vtodo};
pub use weights::{Weight, WeightError, Weights};

/// Schema major of the documents written by this version. A document with a higher
/// major is shown read-only ("please update").
pub const SCHEMA_MAJOR: i64 = 1;

/// This crate's part in [`Replica::adopt_local`](hive_sync::doc::Replica::adopt_local): all ids
/// stay. Those of tasks and lists are random; those of types and settings are the same in every
/// space of a person.
pub const REKEY: hive_sync::doc::KeepIds = hive_sync::doc::KeepIds(&[
    fields::KIND_TASK,
    fields::KIND_LIST,
    fields::KIND_TYPE,
    fields::KIND_SETTINGS,
]);
