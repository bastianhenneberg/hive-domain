//! Tasks and task lists as sync documents (`hive-sync`), with VTODO export and import.
//!
//! Every task and every list is its own document. A task points to its list with `list_id`
//! and orders itself with `sort_key`; lists hold no task ids. Deleting sets `deleted_at`, it
//! never removes anything. Concurrent edits of title or due date give a conflict hint
//! ([`conflict_hints`]); all other fields resolve silently (decision F3).
//!
//! No I/O, no clock: time comes as an argument.
//!
//! With the feature `tools`, the module `tools` holds what a model may do with tasks.

mod fields;
mod list;
mod origin;
mod task;
#[cfg(feature = "tools")]
pub mod tools;
mod vtodo;

/// When a task is due: the shared iCalendar time value of `hive-time`, under its task name.
pub use hive_time::TimeValue as Due;
pub use list::{
    ListPatch, NewList, TaskList, create_list, delete_list, load_list, restore_list, update_list,
};
pub use origin::{MessageId, Origin, OriginError, OriginUri};
pub use task::{
    ConflictHint, HintField, NewTask, Task, TaskError, TaskPatch, conflict_hints, create_task,
    delete_task, load_task, move_task, restore_task, update_task,
};
pub use vtodo::{VTodo, apply_vtodo, from_vtodo, to_vtodo};

/// Schema major of task and list documents written by this version. A document with a higher
/// major is shown read-only ("please update").
pub const SCHEMA_MAJOR: i64 = 1;

/// This crate's part in [`Replica::adopt_local`](hive_sync::doc::Replica::adopt_local): all ids
/// are random, so nothing changes.
pub const REKEY: hive_sync::doc::KeepIds =
    hive_sync::doc::KeepIds(&[fields::KIND_TASK, fields::KIND_LIST]);
