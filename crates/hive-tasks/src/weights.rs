//! What each part of the urgency weighs. All weights are in one place: the built-in ones here,
//! what a person changes in the settings document.

use std::collections::BTreeMap;

use crate::{Key, Priority, Status};

/// A weight in thousandths: `3900` is 3.9. Whole numbers, so every device stores the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Weight(i32);

impl Weight {
    const MAX: i32 = 1_000_000;

    /// From thousandths, −1000 to 1000 as a number.
    #[must_use]
    pub fn from_thousandths(thousandths: i32) -> Option<Self> {
        (-Self::MAX..=Self::MAX)
            .contains(&thousandths)
            .then_some(Self(thousandths))
    }

    /// A weight of this package, known to be in range (a test checks each).
    pub(crate) fn fixed(thousandths: i32) -> Self {
        Self(thousandths)
    }

    /// In thousandths.
    #[must_use]
    pub fn thousandths(self) -> i32 {
        self.0
    }

    /// The number to calculate with: the double nearest to it.
    #[must_use]
    pub fn as_f64(self) -> f64 {
        f64::from(self.0) / 1000.0
    }
}

/// Why a weight cannot be saved.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum WeightError {
    /// Nothing has a weight of that name.
    #[error("there is no weight {0}")]
    UnknownPath(String),
    /// Outside −1000 to 1000, or a window that is not 1 to 365 whole days.
    #[error("the value of weight {0} is out of range")]
    OutOfRange(String),
}

/// Weights by path. The paths:
///
/// | Path | Weighs |
/// |---|---|
/// | `priority/<key>`, `status/<key>` | priority, status |
/// | `due/max`, `due/window_days` | the due date: full when due, falling to 0 over the window |
/// | `age/per_day`, `age/max` | age in days, up to the most |
/// | `factor/<key>` | a factor that applies or not |
/// | `factor/<key>/max` and `/window_days` or `/per_day` | the other shapes of a factor |
/// | `field/<type>/<field>` | the field is filled in |
/// | `value/<type>/<field>/<entry>` | it has this entry, on top; `true` and `false` for yes or no |
/// | `stage/<type>/<stage>` | the stage, in place of the status |
/// | `type/<type>/<one of the first five rows>` | the same, only for this type |
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Weights(BTreeMap<String, Weight>);

impl Weights {
    /// Set a weight.
    ///
    /// # Errors
    /// [`WeightError`].
    pub fn set(&mut self, path: impl Into<String>, weight: Weight) -> Result<(), WeightError> {
        let path = path.into();
        check(&path, weight)?;
        self.0.insert(path, weight);
        Ok(())
    }

    /// A weight.
    #[must_use]
    pub fn get(&self, path: &str) -> Option<Weight> {
        self.0.get(path).copied()
    }

    /// Every weight, by path.
    pub fn iter(&self) -> impl Iterator<Item = (&str, Weight)> {
        self.0.iter().map(|(path, weight)| (path.as_str(), *weight))
    }

    /// For weights of this package, known to be valid (a test checks each).
    pub(crate) fn fixed(&mut self, path: String, thousandths: i32) {
        self.0.insert(path, Weight(thousandths));
    }

    /// The built-in weights.
    #[must_use]
    pub fn standard() -> Self {
        let mut weights = Self::default();
        for (path, thousandths) in [
            ("priority/urgent", 8000),
            ("priority/high", 6000),
            ("priority/medium", 3900),
            ("priority/low", 1800),
            ("status/in_progress", 4000),
            ("status/waiting", -3000),
            ("age/per_day", 50),
            ("age/max", 2000),
            ("due/max", 12_000),
            ("due/window_days", 14_000),
            ("factor/scheduled", 5000),
            ("factor/hidden", -3000),
        ] {
            weights.fixed(path.to_owned(), thousandths);
        }
        weights
    }
}

/// Whether the path names something and the value fits.
pub(crate) fn check(path: &str, weight: Weight) -> Result<(), WeightError> {
    let segments: Vec<&str> = path.split('/').collect();
    let known = match segments.as_slice() {
        ["type", of_type, rest @ ..] => Key::new(of_type).is_ok() && is_common(rest),
        ["field" | "stage", keys @ ..] => keys.len() == 2 && all_keys(keys),
        ["value", keys @ ..] => keys.len() == 3 && all_keys(keys),
        common => is_common(common),
    };
    if !known {
        return Err(WeightError::UnknownPath(path.to_owned()));
    }
    let days = weight.0 / 1000;
    if path.ends_with("/window_days") && !((1..=365).contains(&days) && weight.0 % 1000 == 0) {
        return Err(WeightError::OutOfRange(path.to_owned()));
    }
    Ok(())
}

fn all_keys(keys: &[&str]) -> bool {
    keys.iter().all(|k| Key::new(k).is_ok())
}

/// The paths there can also be for one type.
fn is_common(segments: &[&str]) -> bool {
    match *segments {
        ["priority", key] => Priority::from_key(key).is_known(),
        ["status", key] => {
            let status = Status::from_key(key);
            status.is_known() && !status.is_terminal()
        }
        ["due", part] => matches!(part, "max" | "window_days"),
        ["age", part] => matches!(part, "max" | "per_day"),
        ["factor", key] => Key::new(key).is_ok(),
        ["factor", key, part] => {
            Key::new(key).is_ok() && matches!(part, "max" | "window_days" | "per_day")
        }
        _ => false,
    }
}
