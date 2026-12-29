//! Values, edits and the read view of a document.

use std::borrow::Cow;

use automerge::{AutoCommit, ObjType, ROOT, ReadDoc, ScalarValue};

use crate::envelope::{ChangeHash, DocumentId, Space};

/// Writer id of this installation in one space: 16 random bytes from the caller. New after a
/// reinstall and after restoring a backup; two devices with the same actor damage documents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Actor(pub [u8; 16]);

/// A short field value. The later change wins; the other value stays readable as conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// Empty (e.g. not due, not deleted).
    Null,
    /// Boolean.
    Bool(bool),
    /// Integer (also timestamps in UTC milliseconds).
    Int(i64),
    /// Text value (not merged; long text is an [`Edit::Text`]).
    Str(String),
    /// A value this version cannot represent (written by a newer app). Never written back.
    Unsupported,
}

impl Value {
    /// The text, if this is [`Value::Str`].
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The integer, if this is [`Value::Int`].
    #[must_use]
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(i) => Some(*i),
            _ => None,
        }
    }

    /// The boolean, if this is [`Value::Bool`].
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub(crate) fn from_automerge(v: &automerge::Value<'_>) -> Self {
        match v {
            automerge::Value::Scalar(s) => match s.as_ref() {
                ScalarValue::Null => Self::Null,
                ScalarValue::Boolean(b) => Self::Bool(*b),
                ScalarValue::Int(i) | ScalarValue::Timestamp(i) => Self::Int(*i),
                ScalarValue::Uint(u) => i64::try_from(*u).map_or(Self::Unsupported, Self::Int),
                ScalarValue::Str(s) => Self::Str(s.to_string()),
                _ => Self::Unsupported,
            },
            automerge::Value::Object(_) => Self::Unsupported,
        }
    }

    pub(crate) fn to_scalar(&self) -> Option<ScalarValue> {
        match self {
            Self::Null => Some(ScalarValue::Null),
            Self::Bool(b) => Some(ScalarValue::Boolean(*b)),
            Self::Int(i) => Some(ScalarValue::Int(*i)),
            Self::Str(s) => Some(ScalarValue::Str(s.as_str().into())),
            Self::Unsupported => None,
        }
    }
}

/// One local change to a field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Set a short field.
    Set(String, Value),
    /// Make a long text field equal to this text. Stored as the difference to the current
    /// text, so concurrent edits on two devices are merged. A part with too little in common
    /// (over 1,000 changed words) is replaced as a whole, which keeps long texts fast.
    Text(String, String),
}

impl Edit {
    /// Shorthand for [`Edit::Set`].
    pub fn set(field: impl Into<String>, value: Value) -> Self {
        Self::Set(field.into(), value)
    }

    /// Shorthand for [`Edit::Text`].
    pub fn text(field: impl Into<String>, text: impl Into<String>) -> Self {
        Self::Text(field.into(), text.into())
    }
}

/// Read access to one document.
pub struct DocView {
    pub(crate) id: DocumentId,
    pub(crate) space: Space,
    pub(crate) doc: AutoCommit,
    pub(crate) heads: Vec<ChangeHash>,
}

impl std::fmt::Debug for DocView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocView")
            .field("id", &self.id)
            .field("space", &self.space)
            .field("heads", &self.heads)
            .finish_non_exhaustive()
    }
}

impl DocView {
    /// The record id.
    #[must_use]
    pub fn id(&self) -> DocumentId {
        self.id
    }

    /// The space.
    #[must_use]
    pub fn space(&self) -> &Space {
        &self.space
    }

    /// Current heads, sorted. Equal heads on two devices mean equal state.
    #[must_use]
    pub fn heads(&self) -> &[ChangeHash] {
        &self.heads
    }

    /// The current (winning) value of a short field. `None` if missing or a text field.
    #[must_use]
    pub fn value(&self, field: &str) -> Option<Value> {
        match self.doc.get(ROOT, field) {
            Ok(Some((v, _))) if !matches!(v, automerge::Value::Object(_)) => {
                Some(Value::from_automerge(&v))
            }
            _ => None,
        }
    }

    /// The text of a long text field.
    #[must_use]
    pub fn text(&self, field: &str) -> Option<String> {
        match self.doc.get(ROOT, field) {
            Ok(Some((automerge::Value::Object(ObjType::Text), id))) => self.doc.text(&id).ok(),
            _ => None,
        }
    }

    /// The values that lost against the current one because two devices set the field
    /// concurrently. Empty when there is no conflict. Read straight from the document: it
    /// lasts until someone sets the field again.
    #[must_use]
    pub fn conflicts(&self, field: &str) -> Vec<Value> {
        let Ok(Some((_, winner))) = self.doc.get(ROOT, field) else {
            return Vec::new();
        };
        self.doc
            .get_all(ROOT, field)
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, id)| *id != winner)
            .map(|(v, id)| match v {
                automerge::Value::Object(ObjType::Text) => {
                    self.doc.text(&id).map_or(Value::Unsupported, Value::Str)
                }
                other => Value::from_automerge(&other),
            })
            .collect()
    }

    /// All field names, including ones this version does not know.
    #[must_use]
    pub fn fields(&self) -> Vec<String> {
        self.doc.keys(ROOT).collect()
    }

    /// Whether the field holds a long text.
    #[must_use]
    pub fn is_text(&self, field: &str) -> bool {
        matches!(
            self.doc.get(ROOT, field),
            Ok(Some((automerge::Value::Object(ObjType::Text), _)))
        )
    }

    /// The text field or the short value as text, for comparisons.
    pub(crate) fn render(&self, field: &str) -> Option<Cow<'static, str>> {
        if let Some(t) = self.text(field) {
            return Some(Cow::Owned(format!("text:{t}")));
        }
        self.value(field).map(|v| Cow::Owned(format!("{v:?}")))
    }
}
