//! Subtasks: which task stands under which.

use std::collections::{BTreeMap, BTreeSet};

use hive_sync::envelope::DocumentId;

use crate::Task;

/// What the order of tasks and subtasks needs to know of one task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Node {
    /// The task.
    pub id: DocumentId,
    /// The task it says it belongs to.
    pub parent: Option<DocumentId>,
    /// In the trash.
    pub trashed: bool,
}

impl Node {
    /// A task and what it says of its place.
    #[must_use]
    pub fn new(id: DocumentId, parent: Option<DocumentId>, trashed: bool) -> Self {
        Self {
            id,
            parent,
            trashed,
        }
    }
}

impl From<&Task> for Node {
    fn from(task: &Task) -> Self {
        Self {
            id: task.id,
            parent: task.parent_id,
            trashed: task.is_deleted(),
        }
    }
}

/// The parent each subtask is shown under; a task that is not in the result stands at the top.
///
/// `nodes` are all tasks of one space. A task stands at the top when its parent is missing or in
/// the trash; nothing is written, so it is back in its place once the parent is. Two devices can
/// put A under B and B under A at the same time: then the task of the circle with the smallest
/// id goes to the top, the same on every device.
#[must_use]
pub fn shown_parents(nodes: &[Node]) -> BTreeMap<DocumentId, DocumentId> {
    let live: BTreeSet<DocumentId> = nodes.iter().filter(|n| !n.trashed).map(|n| n.id).collect();
    let mut parents: BTreeMap<DocumentId, DocumentId> = nodes
        .iter()
        .filter_map(|n| Some((n.id, n.parent?)))
        .filter(|(_, parent)| live.contains(parent))
        .collect();
    let mut settled = BTreeSet::new();
    for node in nodes {
        let mut path = Vec::new();
        let mut on_path = BTreeSet::new();
        let mut current = node.id;
        while !settled.contains(&current) && on_path.insert(current) {
            path.push(current);
            let Some(&parent) = parents.get(&current) else {
                break;
            };
            current = parent;
        }
        // Stopped at a task of this very path: from there on it is a circle.
        if parents.contains_key(&current) && !settled.contains(&current) {
            let circle = path.iter().skip_while(|id| **id != current);
            if let Some(top) = circle.min() {
                parents.remove(top);
            }
        }
        settled.extend(path);
    }
    parents
}
