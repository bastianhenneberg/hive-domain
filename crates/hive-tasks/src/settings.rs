//! The settings of a space: whether urgency is used at all, and the weights changed there. One
//! document per space, never deleted.

use std::collections::BTreeMap;

use hive_record::id::IdKey;
use hive_sync::doc::{DocStore, DocView, Edit, Replica, Value};
use hive_sync::envelope::{ChangeHash, OutboxStore, Seal, Space};
use jiff::Timestamp;

use crate::SCHEMA_MAJOR;
use crate::fields::{KIND_SETTINGS, UPDATED_AT};
use crate::ids::{check_space, settings_id};
use crate::setters::setters;
use crate::task::{TaskError, ms, stored_value, write};
use crate::weights::{Weight, Weights, check};

const URGENCY_ENABLED: &str = "urgency_enabled";
const WEIGHT_PREFIX: &str = "weight/";

/// The settings of a space.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Settings {
    /// Whether tasks are ranked by urgency. On unless switched off.
    pub urgency_enabled: bool,
    /// The weights that differ from the level below.
    pub weights: Weights,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            urgency_enabled: true,
            weights: Weights::default(),
        }
    }
}

/// Changes to settings; what is left out stays.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SettingsPatch {
    /// Rank by urgency or not.
    pub urgency_enabled: Option<bool>,
    /// New weights by path ([`Weights`]); `None` goes back to the level below.
    pub weights: BTreeMap<String, Option<Weight>>,
}

impl SettingsPatch {
    setters!(some urgency_enabled: bool);

    /// Set one weight; `None` goes back to the level below.
    #[must_use]
    pub fn weight(mut self, path: impl Into<String>, weight: Option<Weight>) -> Self {
        self.weights.insert(path.into(), weight);
        self
    }
}

/// The settings of a space; the defaults when nobody changed any. A weight this version cannot
/// use is passed over, so the level below counts, and a switch it cannot read counts as on. Both
/// stay in the document. `id_key` is the key of the space.
///
/// # Errors
/// [`TaskError::WrongSpace`] with the key of another space; sync errors.
pub fn load_settings<S: DocStore + OutboxStore, L: Seal>(
    replica: &Replica<S, L>,
    space: &Space,
    id_key: &IdKey,
) -> Result<Settings, TaskError> {
    let id = settings_id(id_key);
    if !replica.exists(id)? {
        return Ok(Settings::default());
    }
    let view = replica.view(id)?;
    check_space(&view, space)?;
    read_settings(&view)
}

fn read_settings(view: &DocView) -> Result<Settings, TaskError> {
    let kind = view.value(hive_sync::doc::KIND_FIELD);
    if kind.as_ref().and_then(Value::as_str) != Some(KIND_SETTINGS) {
        return Err(TaskError::WrongKind(view.id(), KIND_SETTINGS));
    }
    let mut settings = Settings::default();
    if let Some(Value::Bool(enabled)) = view.value(URGENCY_ENABLED) {
        settings.urgency_enabled = enabled;
    }
    for field in view.fields() {
        let weight = view
            .value(&field)
            .and_then(|v| v.as_int())
            .and_then(|i| Weight::from_thousandths(i32::try_from(i).ok()?));
        if let (Some(path), Some(weight)) = (field.strip_prefix(WEIGHT_PREFIX), weight) {
            // Unknown paths and values out of range come from another version.
            let _ = settings.weights.set(path, weight);
        }
    }
    Ok(settings)
}

/// Change the settings of a space. `None` when nothing differs. `id_key` is the key of the space.
///
/// # Errors
/// [`TaskError::Weight`], [`TaskError::WrongSpace`] with the key of another space,
/// [`TaskError::ReadOnly`], sync errors.
pub fn update_settings<S: DocStore + OutboxStore, L: Seal>(
    replica: &mut Replica<S, L>,
    space: &Space,
    id_key: &IdKey,
    patch: &SettingsPatch,
    at: Timestamp,
) -> Result<Option<ChangeHash>, TaskError> {
    let id = settings_id(id_key);
    let exists = replica.exists(id)?;
    if exists {
        check_space(&replica.view(id)?, space)?;
    }
    let mut edits = Vec::new();
    if let Some(enabled) = patch.urgency_enabled {
        edits.push(Edit::set(URGENCY_ENABLED, Value::Bool(enabled)));
    }
    for (path, weight) in &patch.weights {
        let field = format!("{WEIGHT_PREFIX}{path}");
        match weight {
            Some(weight) => {
                check(path, *weight)?;
                edits.push(Edit::set(field, Value::Int(weight.thousandths().into())));
            }
            None if exists && stored_value(&replica.view(id)?, &field).is_some() => {
                edits.push(Edit::set(field, Value::Null));
            }
            None => {}
        }
    }
    if exists {
        return write(replica, id, edits, at);
    }
    if edits.is_empty() {
        return Ok(None);
    }
    edits.push(Edit::set(UPDATED_AT, ms(at)));
    Ok(Some(replica.create(
        space,
        KIND_SETTINGS,
        SCHEMA_MAJOR,
        id,
        &edits,
        at,
    )?))
}
