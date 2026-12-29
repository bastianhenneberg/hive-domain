//! The closed vocabulary of status and priority. A stored key this version does not know is
//! shown, never written.

/// Where a task stands.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Status {
    /// To do.
    #[default]
    Open,
    /// Being worked on.
    InProgress,
    /// Cannot go on until something else happens.
    Waiting,
    /// Finished.
    Done,
    /// Will not be done.
    Cancelled,
    /// A key of a newer app. Counts as open, so the task does not vanish from the list.
    Unknown(String),
}

impl Status {
    /// Every status this version writes, in the order to offer them.
    pub const KNOWN: [Self; 5] = [
        Self::Open,
        Self::InProgress,
        Self::Waiting,
        Self::Done,
        Self::Cancelled,
    ];

    /// The stored key.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Open => "open",
            Self::InProgress => "in_progress",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
            Self::Unknown(key) => key,
        }
    }

    /// From a stored key.
    #[must_use]
    pub fn from_key(key: &str) -> Self {
        Self::KNOWN
            .into_iter()
            .find(|s| s.as_str() == key)
            .unwrap_or_else(|| Self::Unknown(key.to_owned()))
    }

    /// Finished one way or the other: no urgency, not in the open list.
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }

    /// Whether this version knows it, and so may write it.
    #[must_use]
    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }

    /// The status of a task from its two fields. Older apps know only `done`, so it decides
    /// whether the task is finished; `status` says the rest.
    pub(crate) fn of(done: bool, stored: Option<&str>) -> Self {
        let status = stored.map(Self::from_key).unwrap_or_default();
        match (done, status) {
            (true, Self::Cancelled) => Self::Cancelled,
            (true, _) => Self::Done,
            (false, status) if status.is_terminal() => Self::Open,
            (false, status) => status,
        }
    }
}

/// How important a task is. A task without one has no priority.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Priority {
    /// Urgent.
    Urgent,
    /// High.
    High,
    /// Medium.
    Medium,
    /// Low.
    Low,
    /// A key of a newer app.
    Unknown(String),
}

impl Priority {
    /// Every priority this version writes, highest first.
    pub const KNOWN: [Self; 4] = [Self::Urgent, Self::High, Self::Medium, Self::Low];

    /// The stored key.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Urgent => "urgent",
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
            Self::Unknown(key) => key,
        }
    }

    /// From a stored key.
    #[must_use]
    pub fn from_key(key: &str) -> Self {
        Self::KNOWN
            .into_iter()
            .find(|p| p.as_str() == key)
            .unwrap_or_else(|| Self::Unknown(key.to_owned()))
    }

    /// Whether this version knows it, and so may write it.
    #[must_use]
    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }
}
