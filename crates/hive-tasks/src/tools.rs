//! The tools a model may call on tasks and lists, defined once (decision 13).
//!
//! [`TOOLS`] is the closed list. A call is parsed into a [`TaskCall`] (unknown fields are
//! refused, every text is checked) and run by [`execute`] over a [`Replica`] and the
//! [`Known`] summaries of the space. Listing runs on the summaries alone, so a server can answer
//! it without opening a document. There is no tool that deletes for good.

use std::collections::BTreeSet;

use hive_record::text::{TextProblem, check_line, check_text};
use hive_record::tools::{Effect, ToolContext, ToolError, ToolSpec};
use hive_sync::doc::{DocStore, KIND_FIELD, Replica, SyncError};
use hive_sync::envelope::{DocumentId, OutboxStore, Seal, Space};
use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value as Json, json};

use crate::fields::{KIND_LIST, KIND_TASK};
use crate::list::read_list;
use crate::task::read_task;
use crate::{
    Due, NewTask, Origin, Priority, SCHEMA_MAJOR, Status as TaskStatus, Task, TaskError, TaskList,
    TaskPatch, Types, create_task, delete_task, restore_task, update_task,
};

/// Most characters of a title.
pub const TITLE_MAX: usize = 500;
/// Most characters of notes.
pub const NOTES_MAX: usize = 50_000;
/// Most characters of a search text.
pub const QUERY_MAX: usize = 200;
/// Most tasks one `tasks_list` returns.
pub const LIST_MAX: usize = 200;
/// Tasks `tasks_list` returns when no limit is given.
pub const LIST_DEFAULT: usize = 50;

/// The closed list of task tools, in this order. A new tool changes this list and its test.
pub const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "tasks_list",
        description: "List tasks, open ones by default, ordered by list and position. Filters: list, status, a text in the title.",
        effect: Effect::Read,
        input_schema: list_schema,
    },
    ToolSpec {
        name: "tasks_get",
        description: "Read one task with its notes.",
        effect: Effect::Read,
        input_schema: id_schema,
    },
    ToolSpec {
        name: "tasks_create",
        description: "Create a task at the end of a list.",
        effect: Effect::ChangeOwn,
        input_schema: create_schema,
    },
    ToolSpec {
        name: "tasks_update",
        description: "Change a task's title, notes, due date, status, priority or parent. Leave out what stays; null removes a due date, a priority or a parent.",
        effect: Effect::ChangeOwn,
        input_schema: update_schema,
    },
    ToolSpec {
        name: "tasks_move",
        description: "Move a task to a list, at the end or right after another task of that list.",
        effect: Effect::ChangeOwn,
        input_schema: move_schema,
    },
    ToolSpec {
        name: "tasks_trash",
        description: "Move a task to the trash. It can be restored; nothing is deleted for good.",
        effect: Effect::ChangeOwn,
        input_schema: id_schema,
    },
    ToolSpec {
        name: "tasks_restore",
        description: "Take a task out of the trash.",
        effect: Effect::ChangeOwn,
        input_schema: id_schema,
    },
    ToolSpec {
        name: "lists_list",
        description: "List the task lists.",
        effect: Effect::Read,
        input_schema: lists_schema,
    },
];

const PARENT_TEXT: &str = "Make it a subtask of this task.";
const DUE_TEXT: &str = "Due date: 2026-12-24, 2026-12-24T09:00:00, 2026-12-24T09:00:00[Europe/Berlin] or 2026-12-24T09:00:00Z";

fn id_schema() -> Json {
    json!({
        "type": "object",
        "properties": { "id": { "type": "string", "format": "uuid", "description": "The task's id." } },
        "required": ["id"],
        "additionalProperties": false
    })
}

fn list_schema() -> Json {
    json!({
        "type": "object",
        "properties": {
            "list_id": { "type": "string", "format": "uuid", "description": "Only tasks of this list." },
            "status": { "type": "string", "enum": ["open", "done", "all"], "default": "open" },
            "trashed": { "type": "boolean", "default": false, "description": "List the trash instead." },
            "text": { "type": "string", "maxLength": QUERY_MAX, "description": "Only titles containing this text, ignoring case." },
            "limit": { "type": "integer", "minimum": 1, "maximum": LIST_MAX, "default": LIST_DEFAULT }
        },
        "additionalProperties": false
    })
}

fn create_schema() -> Json {
    json!({
        "type": "object",
        "properties": {
            "list_id": { "type": "string", "format": "uuid" },
            "title": { "type": "string", "minLength": 1, "maxLength": TITLE_MAX },
            "notes": { "type": "string", "maxLength": NOTES_MAX },
            "due": { "type": "string", "description": DUE_TEXT },
            "status": { "type": "string", "enum": statuses(), "default": "open" },
            "priority": { "type": "string", "enum": priorities() },
            "parent_id": { "type": "string", "format": "uuid", "description": PARENT_TEXT }
        },
        "required": ["list_id", "title"],
        "additionalProperties": false
    })
}

fn update_schema() -> Json {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string", "format": "uuid" },
            "title": { "type": "string", "minLength": 1, "maxLength": TITLE_MAX },
            "notes": { "type": "string", "maxLength": NOTES_MAX },
            "due": { "type": ["string", "null"], "description": DUE_TEXT },
            "done": { "type": "boolean", "description": "Tick it off or open it again. Not together with status." },
            "status": { "type": "string", "enum": statuses() },
            "priority": { "type": ["string", "null"], "enum": priorities().into_iter().map(Json::from).chain([Json::Null]).collect::<Vec<_>>() },
            "parent_id": { "type": ["string", "null"], "format": "uuid", "description": PARENT_TEXT }
        },
        "required": ["id"],
        "minProperties": 2,
        "additionalProperties": false
    })
}

fn statuses() -> Vec<String> {
    TaskStatus::KNOWN.map(|s| s.as_str().to_owned()).to_vec()
}

fn priorities() -> Vec<String> {
    Priority::KNOWN.map(|p| p.as_str().to_owned()).to_vec()
}

fn move_schema() -> Json {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string", "format": "uuid" },
            "list_id": { "type": "string", "format": "uuid" },
            "after": { "type": "string", "format": "uuid", "description": "Place it right after this task; without it, at the end." }
        },
        "required": ["id", "list_id"],
        "additionalProperties": false
    })
}

fn lists_schema() -> Json {
    json!({
        "type": "object",
        "properties": { "trashed": { "type": "boolean", "default": false, "description": "List the trash instead." } },
        "additionalProperties": false
    })
}

/// A task as lists show it: no notes. A server keeps it beside the document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TaskSummary {
    /// Id.
    pub id: DocumentId,
    /// Its list.
    pub list_id: Option<DocumentId>,
    /// Position in the list.
    pub sort_key: String,
    /// Title.
    pub title: String,
    /// Due date in the document form.
    pub due: Option<String>,
    /// Finished: done or cancelled.
    pub done: bool,
    /// Where it stands. Empty in a summary kept since before 0.9: then only `done` says it.
    #[serde(default)]
    pub status: String,
    /// Priority.
    #[serde(default)]
    pub priority: Option<String>,
    /// The task it is a subtask of.
    #[serde(default)]
    pub parent_id: Option<DocumentId>,
    /// In the trash.
    pub trashed: bool,
    /// Written by a newer app: may only be read.
    pub read_only: bool,
    /// Last change (display only).
    pub updated_at: Option<Timestamp>,
}

impl From<&Task> for TaskSummary {
    fn from(t: &Task) -> Self {
        Self {
            id: t.id,
            list_id: t.list_id,
            sort_key: t.sort_key.clone(),
            title: t.title.clone(),
            due: t.due.as_ref().map(ToString::to_string),
            done: t.done,
            status: t.status.as_str().to_owned(),
            priority: t.priority.as_ref().map(|p| p.as_str().to_owned()),
            parent_id: t.parent_id,
            trashed: t.is_deleted(),
            read_only: t.read_only(),
            updated_at: t.updated_at,
        }
    }
}

/// A list as `lists_list` shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ListSummary {
    /// Id.
    pub id: DocumentId,
    /// Name.
    pub name: String,
    /// Position among lists.
    pub sort_key: String,
    /// In the trash.
    pub trashed: bool,
}

impl From<&TaskList> for ListSummary {
    fn from(l: &TaskList) -> Self {
        Self {
            id: l.id,
            name: l.name.clone(),
            sort_key: l.sort_key.clone(),
            trashed: l.deleted_at.is_some(),
        }
    }
}

/// The summary of one document of this module.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[non_exhaustive]
pub enum Summary {
    /// A task.
    Task(TaskSummary),
    /// A list.
    List(ListSummary),
}

/// Whether documents of a kind are what these tools work on (`task`, `list`). Types and settings
/// are not: no tool reads or changes them.
#[must_use]
pub fn is_own_kind(kind: &str) -> bool {
    kind == KIND_TASK || kind == KIND_LIST
}

/// The summary of a document, `None` when it is no task and no list.
///
/// # Errors
/// [`TaskError`] when the document can't be read.
pub fn summarize<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    id: DocumentId,
) -> Result<Option<Summary>, TaskError> {
    let view = replica.view(id)?;
    let kind = view
        .value(KIND_FIELD)
        .and_then(|v| v.as_str().map(str::to_owned));
    Ok(match kind.as_deref() {
        Some(KIND_TASK) => Some(Summary::Task(TaskSummary::from(&read_task(&view)?))),
        Some(KIND_LIST) => Some(Summary::List(ListSummary::from(&read_list(&view)?))),
        _ => None,
    })
}

/// All tasks and lists of a space, as summaries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Known {
    /// Tasks.
    pub tasks: Vec<TaskSummary>,
    /// Lists.
    pub lists: Vec<ListSummary>,
}

impl Known {
    /// From summaries kept elsewhere (a server's table).
    #[must_use]
    pub fn from_summaries(summaries: impl IntoIterator<Item = Summary>) -> Self {
        let mut known = Self::default();
        for s in summaries {
            match s {
                Summary::Task(t) => known.tasks.push(t),
                Summary::List(l) => known.lists.push(l),
            }
        }
        known
    }

    /// Read every document of a space on a device.
    ///
    /// # Errors
    /// [`TaskError`] when the store or a document fails.
    pub fn of<S: DocStore + OutboxStore, L: Seal>(
        replica: &Replica<S, L>,
        space: &Space,
    ) -> Result<Self, TaskError> {
        let ids = replica.store().documents(space).map_err(SyncError::from)?;
        let mut summaries = Vec::with_capacity(ids.len());
        for id in ids {
            summaries.extend(summarize(replica, id)?);
        }
        Ok(Self::from_summaries(summaries))
    }

    fn list(&self, id: DocumentId) -> Option<&ListSummary> {
        self.lists.iter().find(|l| l.id == id)
    }

    fn task(&self, id: DocumentId) -> Option<&TaskSummary> {
        self.tasks.iter().find(|t| t.id == id)
    }

    /// Sort keys of the live tasks of a list, ascending.
    fn keys_in(&self, list: DocumentId, without: DocumentId) -> Vec<&str> {
        let mut keys: Vec<&str> = self
            .tasks
            .iter()
            .filter(|t| t.list_id == Some(list) && !t.trashed && t.id != without)
            .map(|t| t.sort_key.as_str())
            .collect();
        keys.sort_unstable();
        keys
    }
}

/// Which tasks `tasks_list` shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Status {
    /// Not done.
    #[default]
    Open,
    /// Done.
    Done,
    /// Both.
    All,
}

/// Arguments of `tasks_list`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ListQuery {
    /// Only this list.
    #[serde(default)]
    pub list_id: Option<DocumentId>,
    /// Open, done or all.
    #[serde(default)]
    pub status: Status,
    /// The trash instead of the live tasks.
    #[serde(default)]
    pub trashed: bool,
    /// A text in the title, ignoring case.
    #[serde(default)]
    pub text: Option<String>,
    /// At most this many.
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: DocumentId,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    list_id: DocumentId,
    title: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    due: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    parent_id: Option<DocumentId>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateArgs {
    id: DocumentId,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    due: Arg<String>,
    #[serde(default)]
    done: Option<bool>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    priority: Arg<String>,
    #[serde(default)]
    parent_id: Arg<DocumentId>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveArgs {
    id: DocumentId,
    list_id: DocumentId,
    #[serde(default)]
    after: Option<DocumentId>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListsArgs {
    #[serde(default)]
    trashed: bool,
}

/// A field of an update: left out keeps it, `null` removes it.
#[derive(Default)]
enum Arg<T> {
    #[default]
    Keep,
    Clear,
    Set(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Arg<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Option::<T>::deserialize(d)?.map_or(Self::Clear, Self::Set))
    }
}

impl<T> Arg<T> {
    /// As a patch has it.
    #[expect(
        clippy::option_option,
        reason = "the form of a patch: keep, empty, set"
    )]
    fn change<U>(
        self,
        read: impl FnOnce(T) -> Result<U, ToolError>,
    ) -> Result<Option<Option<U>>, ToolError> {
        Ok(match self {
            Self::Keep => None,
            Self::Clear => Some(None),
            Self::Set(value) => Some(Some(read(value)?)),
        })
    }
}

/// A parsed call of one of [`TOOLS`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TaskCall {
    /// `tasks_list`.
    List(ListQuery),
    /// `tasks_get`.
    Get(DocumentId),
    /// `tasks_create`.
    Create {
        /// List.
        list_id: DocumentId,
        /// Title.
        title: String,
        /// Notes.
        notes: String,
        /// Due date.
        due: Option<Due>,
        /// Status.
        status: TaskStatus,
        /// Priority.
        priority: Option<Priority>,
        /// The task it is a subtask of.
        parent_id: Option<DocumentId>,
    },
    /// `tasks_update`.
    Update(DocumentId, Box<TaskPatch>),
    /// `tasks_move`.
    Move {
        /// Task.
        id: DocumentId,
        /// Target list.
        list_id: DocumentId,
        /// Right after this task, or at the end.
        after: Option<DocumentId>,
    },
    /// `tasks_trash`.
    Trash(DocumentId),
    /// `tasks_restore`.
    Restore(DocumentId),
    /// `lists_list`.
    Lists {
        /// The trash instead of the live lists.
        trashed: bool,
    },
}

fn args<T: for<'de> Deserialize<'de>>(arguments: &Json) -> Result<T, ToolError> {
    // MCP allows leaving out the arguments of a tool that needs none.
    let empty = Json::Object(serde_json::Map::new());
    let arguments = if arguments.is_null() {
        &empty
    } else {
        arguments
    };
    T::deserialize(arguments).map_err(|e| ToolError::InvalidArguments(e.to_string()))
}

fn text_problem(field: &str, p: TextProblem, max: usize) -> ToolError {
    ToolError::InvalidArguments(match p {
        TextProblem::Control => format!("{field} contains control or format characters"),
        TextProblem::TooLong => format!("{field} has more than {max} characters"),
    })
}

fn title(t: &str) -> Result<(), ToolError> {
    check_line(t, TITLE_MAX).map_err(|p| text_problem("title", p, TITLE_MAX))?;
    if t.trim().is_empty() {
        return Err(ToolError::InvalidArguments("title is empty".into()));
    }
    Ok(())
}

fn notes(n: &str) -> Result<(), ToolError> {
    check_text(n, NOTES_MAX).map_err(|p| text_problem("notes", p, NOTES_MAX))
}

fn due(text: &str) -> Result<Due, ToolError> {
    let due: Due = text
        .parse()
        .map_err(|_| ToolError::InvalidArguments(format!("due: {DUE_TEXT}")))?;
    due.check()
        .map_err(|e| ToolError::InvalidArguments(format!("due: {e}")))?;
    Ok(due)
}

fn status(key: &str) -> Result<TaskStatus, ToolError> {
    let status = TaskStatus::from_key(key);
    status.is_known().then_some(status).ok_or_else(|| {
        ToolError::InvalidArguments(format!("status is one of {}", statuses().join(", ")))
    })
}

fn priority(key: &str) -> Result<Priority, ToolError> {
    let priority = Priority::from_key(key);
    priority.is_known().then_some(priority).ok_or_else(|| {
        ToolError::InvalidArguments(format!("priority is one of {}", priorities().join(", ")))
    })
}

impl TaskCall {
    /// Parse a call by tool name and JSON arguments.
    ///
    /// # Errors
    /// [`ToolError::UnknownTool`], [`ToolError::InvalidArguments`].
    pub fn parse(name: &str, arguments: &Json) -> Result<Self, ToolError> {
        let call = match name {
            "tasks_list" => {
                let q: ListQuery = args(arguments)?;
                if let Some(t) = &q.text {
                    check_line(t, QUERY_MAX).map_err(|p| text_problem("text", p, QUERY_MAX))?;
                }
                if q.limit.is_some_and(|l| l == 0 || l > LIST_MAX) {
                    return Err(ToolError::InvalidArguments(format!(
                        "limit is 1 to {LIST_MAX}"
                    )));
                }
                Self::List(q)
            }
            "tasks_get" => Self::Get(args::<IdArgs>(arguments)?.id),
            "tasks_create" => {
                let a: CreateArgs = args(arguments)?;
                title(&a.title)?;
                notes(&a.notes)?;
                Self::Create {
                    list_id: a.list_id,
                    title: a.title,
                    notes: a.notes,
                    due: a.due.as_deref().map(due).transpose()?,
                    status: a
                        .status
                        .as_deref()
                        .map(status)
                        .transpose()?
                        .unwrap_or_default(),
                    priority: a.priority.as_deref().map(priority).transpose()?,
                    parent_id: a.parent_id,
                }
            }
            "tasks_update" => {
                let a: UpdateArgs = args(arguments)?;
                if let Some(t) = &a.title {
                    title(t)?;
                }
                if let Some(n) = &a.notes {
                    notes(n)?;
                }
                if a.done.is_some() && a.status.is_some() {
                    return Err(ToolError::InvalidArguments(
                        "name either done or status".into(),
                    ));
                }
                let patch = TaskPatch {
                    title: a.title,
                    notes: a.notes,
                    due: a.due.change(|text| due(&text))?,
                    done: a.done,
                    status: a.status.as_deref().map(status).transpose()?,
                    priority: a.priority.change(|key| priority(&key))?,
                    parent_id: a.parent_id.change(Ok)?,
                    ..TaskPatch::default()
                };
                if patch == TaskPatch::default() {
                    return Err(ToolError::InvalidArguments(
                        "name at least one of title, notes, due, done, status, priority, parent_id"
                            .into(),
                    ));
                }
                Self::Update(a.id, Box::new(patch))
            }
            "tasks_move" => {
                let a: MoveArgs = args(arguments)?;
                if a.after == Some(a.id) {
                    return Err(ToolError::InvalidArguments(
                        "after names the task itself".into(),
                    ));
                }
                Self::Move {
                    id: a.id,
                    list_id: a.list_id,
                    after: a.after,
                }
            }
            "tasks_trash" => Self::Trash(args::<IdArgs>(arguments)?.id),
            "tasks_restore" => Self::Restore(args::<IdArgs>(arguments)?.id),
            "lists_list" => Self::Lists {
                trashed: args::<ListsArgs>(arguments)?.trashed,
            },
            other => return Err(ToolError::UnknownTool(other.to_owned())),
        };
        Ok(call)
    }

    /// The tool's name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::List(_) => "tasks_list",
            Self::Get(_) => "tasks_get",
            Self::Create { .. } => "tasks_create",
            Self::Update(..) => "tasks_update",
            Self::Move { .. } => "tasks_move",
            Self::Trash(_) => "tasks_trash",
            Self::Restore(_) => "tasks_restore",
            Self::Lists { .. } => "lists_list",
        }
    }

    /// What it does, as [`TOOLS`] says.
    #[must_use]
    pub fn effect(&self) -> Effect {
        match self {
            Self::List(_) | Self::Get(_) | Self::Lists { .. } => Effect::Read,
            Self::Create { .. }
            | Self::Update(..)
            | Self::Move { .. }
            | Self::Trash(_)
            | Self::Restore(_) => Effect::ChangeOwn,
        }
    }

    /// The documents [`execute`] opens: a caller that keeps documents elsewhere loads these
    /// (and nothing else) into the replica first. Listing needs none.
    ///
    /// A new parent is among them. The tasks above it are not known here: a caller that wants a
    /// circle through several tasks refused loads those too. One that slips through does no harm,
    /// [`shown_parents`](crate::shown_parents) breaks it the same way everywhere.
    #[must_use]
    pub fn documents(&self) -> Vec<DocumentId> {
        match self {
            Self::List(_) | Self::Lists { .. } => Vec::new(),
            Self::Create { parent_id, .. } => parent_id.iter().copied().collect(),
            Self::Update(id, patch) => {
                let parent = patch.parent_id.flatten().filter(|p| p != id);
                std::iter::once(*id).chain(parent).collect()
            }
            Self::Get(id) | Self::Move { id, .. } | Self::Trash(id) | Self::Restore(id) => {
                vec![*id]
            }
        }
    }

    /// The answer of a listing call from the summaries alone; `None` for the other calls.
    #[must_use]
    pub fn answer_from(&self, known: &Known) -> Option<Json> {
        match self {
            Self::List(q) => Some(list_tasks(known, q)),
            Self::Lists { trashed } => Some(list_lists(known, *trashed)),
            _ => None,
        }
    }
}

fn list_lists(known: &Known, trashed: bool) -> Json {
    let mut lists: Vec<&ListSummary> = known
        .lists
        .iter()
        .filter(|l| l.trashed == trashed)
        .collect();
    lists.sort_by(|a, b| a.sort_key.cmp(&b.sort_key).then(a.id.cmp(&b.id)));
    json!({ "lists": lists })
}

fn list_tasks(known: &Known, q: &ListQuery) -> Json {
    let needle = q.text.as_deref().map(str::to_lowercase);
    let order: BTreeSet<(&str, DocumentId)> = known
        .lists
        .iter()
        .map(|l| (l.sort_key.as_str(), l.id))
        .collect();
    let list_rank = |id: Option<DocumentId>| {
        id.and_then(|id| order.iter().position(|(_, l)| *l == id))
            .unwrap_or(usize::MAX)
    };
    let mut tasks: Vec<&TaskSummary> = known
        .tasks
        .iter()
        .filter(|t| t.trashed == q.trashed)
        .filter(|t| q.list_id.is_none_or(|l| t.list_id == Some(l)))
        .filter(|t| match q.status {
            Status::Open => !t.done,
            Status::Done => t.done,
            Status::All => true,
        })
        .filter(|t| {
            needle
                .as_deref()
                .is_none_or(|n| t.title.to_lowercase().contains(n))
        })
        .collect();
    tasks.sort_by(|a, b| {
        list_rank(a.list_id)
            .cmp(&list_rank(b.list_id))
            .then_with(|| a.sort_key.cmp(&b.sort_key))
            .then_with(|| a.id.cmp(&b.id))
    });
    let limit = q.limit.unwrap_or(LIST_DEFAULT);
    let more = tasks.len() > limit;
    tasks.truncate(limit);
    json!({ "tasks": tasks, "more": more })
}

/// A sort key strictly between `low` and `high` (`None` = no upper bound), compared as text;
/// `None` when there is none in printable ASCII. Keys this writes end in `V`, so there is always
/// room after them.
#[must_use]
pub fn sort_key_between(low: &str, high: Option<&str>) -> Option<String> {
    let Some(high) = high else {
        return Some(format!("{low}V"));
    };
    if low >= high {
        return None;
    }
    // Not a prefix: the first differing byte of `low` is the lower one, so `low` + anything
    // stays below `high`.
    let Some(rest) = high.strip_prefix(low) else {
        return Some(format!("{low}V"));
    };
    // `high` = `low` + `rest`: `low` + something below `rest` that is not empty.
    below(rest).map(|k| format!("{low}{k}"))
}

/// A non-empty key below `x`; `None` only when `x` is one character at or below `!`.
fn below(x: &str) -> Option<String> {
    let first = x.bytes().next()?;
    if first > b'!' {
        return Some("!V".to_owned());
    }
    // ASCII, so one byte is one character.
    let (c, rest) = x.split_at(1);
    (!rest.is_empty()).then(|| format!("{c}{}", below(rest).unwrap_or_default()))
}

fn task_json(t: &Task) -> Json {
    json!({
        "id": t.id,
        "list_id": t.list_id,
        "title": t.title,
        "notes": t.notes,
        "due": t.due.as_ref().map(ToString::to_string),
        // Foreign text like title and notes: the sender of a mail chose its Message-ID.
        "origin": t.origin.as_ref().map(Origin::uri),
        "done": t.done,
        "status": t.status.as_str(),
        "priority": t.priority.as_ref().map(Priority::as_str),
        "parent_id": t.parent_id,
        "type": t.type_key.as_ref().map(ToString::to_string),
        "trashed": t.is_deleted(),
        "read_only": t.read_only(),
        "created_at": t.created_at,
        "updated_at": t.updated_at,
    })
}

fn tool_error(e: TaskError, id: DocumentId) -> ToolError {
    match e {
        TaskError::Sync(SyncError::NotFound(_)) | TaskError::WrongKind(..) => {
            ToolError::NotFound(id)
        }
        TaskError::ReadOnly(id, _) => ToolError::ReadOnly(id),
        TaskError::InvalidDue(e) => ToolError::InvalidArguments(format!("due: {e}")),
        TaskError::Invalid(m) => ToolError::InvalidArguments(m),
        TaskError::Refused(why) => ToolError::InvalidArguments(why.to_string()),
        e @ (TaskError::Sync(_)
        | TaskError::WrongSpace(..)
        | TaskError::Type(_)
        | TaskError::Weight(_)) => ToolError::internal(e),
    }
}

/// The live list a task may go to.
fn live_list(known: &Known, id: DocumentId) -> Result<(), ToolError> {
    match known.list(id) {
        None => Err(ToolError::NotFound(id)),
        Some(l) if l.trashed => Err(ToolError::Trashed(id)),
        Some(_) => Ok(()),
    }
}

/// The live task another one may be put under.
fn live_parent(known: &Known, id: Option<DocumentId>) -> Result<(), ToolError> {
    let Some(id) = id else { return Ok(()) };
    match known.task(id) {
        None => Err(ToolError::NotFound(id)),
        Some(t) if t.trashed => Err(ToolError::Trashed(id)),
        Some(_) => Ok(()),
    }
}

/// Where a task goes in a list: right after `after`, or at the end.
fn position(
    known: &Known,
    list: DocumentId,
    task: DocumentId,
    after: Option<DocumentId>,
) -> Result<String, ToolError> {
    let keys = known.keys_in(list, task);
    let (low, high) = match after {
        None => (keys.last().copied().unwrap_or(""), None),
        Some(a) => {
            let other = known.task(a).ok_or(ToolError::NotFound(a))?;
            if other.trashed {
                return Err(ToolError::Trashed(a));
            }
            if other.list_id != Some(list) {
                return Err(ToolError::InvalidArguments(
                    "after names a task of another list".into(),
                ));
            }
            let low = other.sort_key.as_str();
            (low, keys.iter().copied().find(|k| *k > low))
        }
    };
    sort_key_between(low, high).ok_or(ToolError::Refused(
        "there is no room for a position there; place it elsewhere",
    ))
}

fn changed(id: DocumentId, changed: bool) -> Json {
    json!({ "id": id, "changed": changed })
}

/// Run a call. Listing runs on `known` alone; the other calls open their documents in
/// `replica` (see [`TaskCall::documents`]) and write there, which puts the changes into its
/// outbox. `types` are those in force in the space; a change that breaks the rules of a task's
/// type is refused.
///
/// # Errors
/// [`ToolError`]: the model's to fix, but [`ToolError::Internal`].
pub fn execute<S: DocStore + OutboxStore, L: Seal>(
    call: &TaskCall,
    replica: &mut Replica<S, L>,
    known: &Known,
    types: &Types,
    ctx: &ToolContext<'_>,
) -> Result<Json, ToolError> {
    let load = |replica: &Replica<S, L>, id| {
        let task = crate::load_task(replica, id).map_err(|e| tool_error(e, id))?;
        if &task.space == ctx.space {
            Ok(task)
        } else {
            Err(ToolError::NotFound(id))
        }
    };
    match call {
        TaskCall::List(q) => Ok(list_tasks(known, q)),
        TaskCall::Lists { trashed } => Ok(list_lists(known, *trashed)),
        TaskCall::Get(id) => Ok(task_json(&load(replica, *id)?)),
        TaskCall::Create {
            list_id,
            title,
            notes,
            due,
            status,
            priority,
            parent_id,
        } => {
            live_list(known, *list_id)?;
            live_parent(known, *parent_id)?;
            let id = ctx.new_id;
            let sort_key = position(known, *list_id, id, None)?;
            // A tool never sets origin or type: the app knows where a task came from, a model
            // could be talked into a false one.
            let new = NewTask {
                notes: notes.clone(),
                due: due.clone(),
                status: status.clone(),
                priority: priority.clone(),
                parent_id: *parent_id,
                ..NewTask::new(id, ctx.space.clone(), *list_id, sort_key, title.clone())
            };
            create_task(replica, &new, types, ctx.at).map_err(|e| tool_error(e, id))?;
            Ok(json!({ "id": id, "changed": true }))
        }
        TaskCall::Update(id, patch) => {
            let task = load(replica, *id)?;
            writable(&task)?;
            live_parent(known, patch.parent_id.flatten())?;
            let change =
                update_task(replica, *id, patch, types, ctx.at).map_err(|e| tool_error(e, *id))?;
            Ok(changed(*id, change.is_some()))
        }
        TaskCall::Move { id, list_id, after } => {
            let task = load(replica, *id)?;
            writable(&task)?;
            live_list(known, *list_id)?;
            let patch = TaskPatch {
                list_id: Some(*list_id),
                sort_key: Some(position(known, *list_id, *id, *after)?),
                ..TaskPatch::default()
            };
            let change =
                update_task(replica, *id, &patch, types, ctx.at).map_err(|e| tool_error(e, *id))?;
            Ok(changed(*id, change.is_some()))
        }
        TaskCall::Trash(id) => {
            let task = load(replica, *id)?;
            if task.read_only() {
                return Err(ToolError::ReadOnly(*id));
            }
            if task.is_deleted() {
                return Ok(changed(*id, false));
            }
            let change =
                delete_task(replica, *id, ctx.by, ctx.at).map_err(|e| tool_error(e, *id))?;
            Ok(changed(*id, change.is_some()))
        }
        TaskCall::Restore(id) => {
            let task = load(replica, *id)?;
            if task.read_only() {
                return Err(ToolError::ReadOnly(*id));
            }
            let change = restore_task(replica, *id, ctx.at).map_err(|e| tool_error(e, *id))?;
            Ok(changed(*id, change.is_some()))
        }
    }
}

/// Only live tasks of this version are changed; a trashed one is restored first.
fn writable(task: &Task) -> Result<(), ToolError> {
    if task.schema > SCHEMA_MAJOR {
        return Err(ToolError::ReadOnly(task.id));
    }
    if task.is_deleted() {
        return Err(ToolError::Trashed(task.id));
    }
    Ok(())
}
