//! Urgency: a weighted sum like Taskwarrior's, with every part of it on show.
//!
//! Computed, never stored: age and the way to a due date change without anyone writing. The
//! parts are data ([`FactorDef`]). Built in is only what a task itself knows; whoever knows more
//! (projects, comments) registers its factor and says for each task what is the case
//! ([`Signals`]). [`Factors::standard`] has those this package brings along.

use std::collections::{BTreeMap, BTreeSet};

use crate::setters::setters;
use crate::types::PLAIN;
use crate::weights::{Weight, Weights};
use crate::{FieldValue, Hold, Key, Now, Status, Task, TypeDef, Types};

const PRIORITY: &str = "priority";
const STATUS: &str = "status";
const AGE: &str = "age";
const DUE: &str = "due";
/// The day to work on it has come. A caller that plans in another way (time blocks) sends the
/// signal of the same name; both together count once.
const SCHEDULED: &str = "scheduled";
/// The task says it itself. A signal of the same name counts with it, once.
const NEXT: &str = "next";
const BLOCKING: &str = "blocking";
const BLOCKED: &str = "blocked";
/// Hidden until a day. Not on top of the status "waiting", which says the same.
const HIDDEN: &str = "hidden";
const BUILT_IN: [&str; 6] = [PRIORITY, STATUS, AGE, DUE, SCHEDULED, HIDDEN];

/// How a registered factor counts, with its weights unless settings say otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Shape {
    /// Its weight if it applies.
    Applies(Weight),
    /// By days left: full at 0 and after, falling to nothing over the window.
    Near {
        /// The full weight.
        max: Weight,
        /// The window in days.
        window_days: u16,
    },
    /// So much for each day, up to a most.
    PerDay {
        /// For one day.
        per_day: Weight,
        /// The most.
        max: Weight,
    },
}

/// A factor somebody registers.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FactorDef {
    /// Its key, in weights and in the breakdown.
    pub key: Key,
    /// How it counts.
    pub shape: Shape,
    /// The factor that does not count for a task that has a signal for this one, also when this
    /// one adds nothing yet: a deadline far away still takes the place of the due date.
    pub replaces: Option<Key>,
}

impl FactorDef {
    /// A factor beside the others.
    #[must_use]
    pub fn new(key: Key, shape: Shape) -> Self {
        Self {
            key,
            shape,
            replaces: None,
        }
    }

    setters!(some replaces: Key);

    /// `next`: the task is to be done next. Known from the task itself.
    #[must_use]
    pub fn next() -> Self {
        Self::ours(NEXT, 15_000)
    }

    /// `blocking`: it holds up another task. [`Signals::held`] says so.
    #[must_use]
    pub fn blocking() -> Self {
        Self::ours(BLOCKING, 8000)
    }

    /// `blocked`: another task holds it up. [`Signals::held`] says so.
    #[must_use]
    pub fn blocked() -> Self {
        Self::ours(BLOCKED, -5000)
    }

    fn ours(key: &'static str, thousandths: i32) -> Self {
        let weight = Weight::fixed(thousandths);
        Self::new(Key::fixed(key), Shape::Applies(weight))
    }

    /// Whether the task or the caller says something about it.
    fn is_said(&self, task: &Task, signals: &Signals) -> bool {
        self.applies(task, signals) || signals.days.contains_key(&self.key)
    }

    fn applies(&self, task: &Task, signals: &Signals) -> bool {
        let of_task = task.next && self.key.as_str() == NEXT;
        // One of that name that counts days is another matter: the task says no days.
        signals.applies.contains(&self.key) || (of_task && matches!(self.shape, Shape::Applies(_)))
    }
}

/// Why a factor cannot be registered.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FactorError {
    /// The key is taken.
    #[error("there is already a factor {0}")]
    Taken(Key),
    /// It replaces one that is not there.
    #[error("there is no factor {0} to replace")]
    NothingToReplace(Key),
    /// The window is not 1 to 365 days.
    #[error("the window of factor {0} is not 1 to 365 days")]
    Window(Key),
}

/// The registered factors: none by default, [`Factors::standard`] has those of this package.
///
/// They are added up after the built-in ones in this order; one that replaces a built-in one in
/// its place. The order shows in the breakdown, and it can move the rounded sum by a tenth,
/// because doubles are added.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Factors(Vec<FactorDef>);

impl Factors {
    /// The factors this package has the data for: `blocking`, `blocked` and `next`. Whoever needs
    /// them in another place among its own starts with none and registers each.
    #[must_use]
    pub fn standard() -> Self {
        Self(vec![
            FactorDef::blocking(),
            FactorDef::blocked(),
            FactorDef::next(),
        ])
    }

    /// Register a factor.
    ///
    /// # Errors
    /// [`FactorError`].
    pub fn register(&mut self, factor: FactorDef) -> Result<(), FactorError> {
        if self.knows(&factor.key) {
            return Err(FactorError::Taken(factor.key));
        }
        if let Some(other) = factor.replaces.as_ref().filter(|k| !self.knows(k)) {
            return Err(FactorError::NothingToReplace(other.clone()));
        }
        if matches!(factor.shape, Shape::Near { window_days, .. } if !(1..=365).contains(&window_days))
        {
            return Err(FactorError::Window(factor.key));
        }
        self.0.push(factor);
        Ok(())
    }

    fn knows(&self, key: &Key) -> bool {
        BUILT_IN.contains(&key.as_str()) || self.0.iter().any(|f| f.key == *key)
    }

    /// The registered factors.
    pub fn iter(&self) -> impl Iterator<Item = &FactorDef> {
        self.0.iter()
    }
}

/// What the caller knows of one task, by the key of the factor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Signals {
    /// Factors that apply ([`Shape::Applies`], and `scheduled`).
    pub applies: BTreeSet<Key>,
    /// Days for the others: left ([`Shape::Near`]) or gone by ([`Shape::PerDay`]).
    pub days: BTreeMap<Key, i32>,
}

impl Signals {
    /// What [`holds`](crate::holds) found for the task: `blocked`, `blocking`, both or neither.
    #[must_use]
    pub fn held(mut self, hold: Hold) -> Self {
        for (key, holds) in [(BLOCKED, hold.blocked), (BLOCKING, hold.blocking)] {
            if holds {
                self.applies.insert(Key::fixed(key));
            }
        }
        self
    }

    /// This factor applies.
    #[must_use]
    pub fn applying(mut self, factor: Key) -> Self {
        self.applies.insert(factor);
        self
    }

    /// The days of this factor, left or gone by.
    #[must_use]
    pub fn with_days(mut self, factor: Key, days: i32) -> Self {
        self.days.insert(factor, days);
        self
    }
}

/// The weights in force: a list of levels, lowest first. Lowest are the built-in ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Levels {
    levels: Vec<(Key, Weights)>,
    /// Whether any weight is for one type only. Mostly none is, and then nobody has to look.
    by_type: bool,
}

impl Levels {
    /// The built-in weights and those the factors come with, as level `standard`.
    #[must_use]
    pub fn standard(factors: &Factors) -> Self {
        let mut weights = Weights::standard();
        for FactorDef { key, shape, .. } in factors.iter() {
            match *shape {
                Shape::Applies(weight) => {
                    weights.fixed(format!("factor/{key}"), weight.thousandths());
                }
                Shape::Near { max, window_days } => {
                    weights.fixed(format!("factor/{key}/max"), max.thousandths());
                    weights.fixed(
                        format!("factor/{key}/window_days"),
                        i32::from(window_days) * 1000,
                    );
                }
                Shape::PerDay { per_day, max } => {
                    weights.fixed(format!("factor/{key}/per_day"), per_day.thousandths());
                    weights.fixed(format!("factor/{key}/max"), max.thousandths());
                }
            }
        }
        Self {
            levels: vec![(Key::fixed("standard"), weights)],
            by_type: false,
        }
    }

    /// Put a level on top.
    #[must_use]
    pub fn with(mut self, name: Key, weights: Weights) -> Self {
        self.by_type |= weights.iter().any(|(path, _)| path.starts_with("type/"));
        self.levels.push((name, weights));
        self
    }

    /// The weight of the highest level that has one.
    fn get(&self, path: &str) -> Option<(Weight, &Key)> {
        self.levels
            .iter()
            .rev()
            .find_map(|(name, weights)| Some((weights.get(path)?, name)))
    }
}

/// One part of the sum.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Part {
    /// The factor: `priority`, `due` …, the key of a registered one, `field/<field>` or
    /// `value/<field>/<entry>`.
    pub factor: String,
    /// What it adds, rounded to show. The sum is made of the exact values.
    pub value: f64,
    /// The weight that counted, to change it.
    pub path: String,
    /// The level that weight is from.
    pub level: Key,
}

/// How urgent a task is, and why.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Score {
    /// The sum, rounded to one digit.
    pub total: f64,
    /// Its parts in the order they were added; what adds nothing is left out.
    pub parts: Vec<Part>,
}

/// Everything the urgency of a task depends on but the task and the moment.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Urgency<'a> {
    /// The registered factors.
    pub factors: &'a Factors,
    /// The weights.
    pub levels: &'a Levels,
    /// The types.
    pub types: &'a Types,
}

impl<'a> Urgency<'a> {
    /// From the registered factors, the weights and the types in force.
    #[must_use]
    pub fn new(factors: &'a Factors, levels: &'a Levels, types: &'a Types) -> Self {
        Self {
            factors,
            levels,
            types,
        }
    }

    /// How urgent a task is now. A finished one is not.
    #[must_use]
    pub fn score(&self, task: &Task, signals: &Signals, now: &Now<'_>) -> Score {
        if task.status.is_terminal() {
            return Score::default();
        }
        let replaced = self
            .factors
            .iter()
            .filter(|f| f.is_said(task, signals))
            .filter_map(|f| f.replaces.as_ref())
            .collect();
        let mut sum = Sum {
            levels: self.levels,
            type_key: task.type_key.as_ref().map_or(PLAIN, Key::as_str),
            def: task.type_key.as_ref().and_then(|k| self.types.get(k)),
            replaced,
            total: 0.0,
            parts: Vec::new(),
        };
        let takes_place_of = |f: &&FactorDef, built_in: &str| {
            f.replaces.as_ref().is_some_and(|k| k.as_str() == built_in)
        };
        for built_in in BUILT_IN {
            for factor in self.factors.iter().filter(|f| takes_place_of(f, built_in)) {
                sum.registered(factor, task, signals);
            }
            sum.built_in(built_in, task, signals, now, self.types);
        }
        for factor in self.factors.iter() {
            if !BUILT_IN.iter().any(|b| takes_place_of(&factor, b)) {
                sum.registered(factor, task, signals);
            }
        }
        sum.fields(task);
        Score {
            total: round(sum.total),
            parts: sum.parts,
        }
    }
}

/// The sum while it is made.
struct Sum<'a> {
    levels: &'a Levels,
    type_key: &'a str,
    def: Option<&'a TypeDef>,
    replaced: BTreeSet<&'a Key>,
    total: f64,
    parts: Vec<Part>,
}

impl<'a> Sum<'a> {
    /// The weight in force: one for this type before a general one, then the highest level.
    fn weight(&self, path: &str) -> Option<(f64, String, &'a Key)> {
        if self.levels.by_type {
            let of_type = format!("type/{}/{path}", self.type_key);
            if let Some((weight, level)) = self.levels.get(&of_type) {
                return Some((weight.as_f64(), of_type, level));
            }
        }
        let (weight, level) = self.levels.get(path)?;
        Some((weight.as_f64(), path.to_owned(), level))
    }

    fn counts(&self, factor: &str) -> bool {
        !self.replaced.iter().any(|k| k.as_str() == factor)
            && self.def.is_none_or(|t| {
                t.counts.is_empty() || t.counts.iter().any(|k| k.as_str() == factor)
            })
    }

    /// Add `amount(weight)` for a factor.
    fn add(&mut self, factor: &str, path: &str, amount: impl FnOnce(f64) -> f64) {
        if !self.counts(factor) {
            return;
        }
        let Some((weight, path, level)) = self.weight(path) else {
            return;
        };
        let value = amount(weight);
        if value == 0.0 {
            return;
        }
        self.total += value;
        self.parts.push(Part {
            factor: factor.to_owned(),
            value: round(value),
            path,
            level: level.clone(),
        });
    }

    fn near(&mut self, factor: &str, base: &str, days: i32) {
        let Some((window, ..)) = self.weight(&format!("{base}/window_days")) else {
            return;
        };
        self.add(factor, &format!("{base}/max"), |max| {
            let days = f64::from(days);
            if days <= 0.0 {
                max
            } else if days >= window {
                0.0
            } else {
                max * (1.0 - days / window)
            }
        });
    }

    fn per_day(&mut self, factor: &str, base: &str, days: i32) {
        let Some((most, ..)) = self.weight(&format!("{base}/max")) else {
            return;
        };
        self.add(factor, &format!("{base}/per_day"), |per_day| {
            (f64::from(days.max(0)) * per_day).min(most)
        });
    }

    fn built_in(
        &mut self,
        factor: &str,
        task: &Task,
        signals: &Signals,
        now: &Now<'_>,
        types: &Types,
    ) {
        match factor {
            PRIORITY => {
                if let Some(priority) = &task.priority {
                    self.add(PRIORITY, &format!("priority/{}", priority.as_str()), |w| w);
                }
            }
            STATUS => {
                let stage = task
                    .stage(types)
                    .map(|s| format!("stage/{}/{s}", self.type_key))
                    .filter(|path| self.weight(path).is_some());
                let status = stage.unwrap_or_else(|| format!("status/{}", task.status.as_str()));
                self.add(STATUS, &status, |w| w);
            }
            AGE => {
                if let Some(created) = task.created_at {
                    self.per_day(AGE, AGE, now.days_since(created));
                }
            }
            DUE => {
                if let Some(due) = &task.due {
                    self.near(DUE, DUE, now.days_until(due));
                }
            }
            SCHEDULED => {
                let planned = signals.applies.iter().any(|k| k.as_str() == SCHEDULED);
                if planned || task.scheduled.as_ref().is_some_and(|s| now.reached(s)) {
                    self.add(SCHEDULED, "factor/scheduled", |w| w);
                }
            }
            HIDDEN if task.is_hidden(now) && task.status != Status::Waiting => {
                self.add(HIDDEN, "factor/hidden", |w| w);
            }
            _ => {}
        }
    }

    fn registered(&mut self, factor: &FactorDef, task: &Task, signals: &Signals) {
        let key = factor.key.as_str();
        let base = format!("factor/{key}");
        let days = signals.days.get(&factor.key).copied();
        match factor.shape {
            Shape::Applies(_) => {
                if factor.applies(task, signals) {
                    self.add(key, &base, |w| w);
                }
            }
            Shape::Near { .. } => {
                if let Some(days) = days {
                    self.near(key, &base, days);
                }
            }
            Shape::PerDay { .. } => {
                if let Some(days) = days {
                    self.per_day(key, &base, days);
                }
            }
        }
    }

    /// The type's own fields: one weight for being filled in, one for the entry on top.
    fn fields(&mut self, task: &Task) {
        let Some(def) = self.def else { return };
        let Some(data) = task.data.get(&def.key) else {
            return;
        };
        for (key, value) in data {
            let Some(field) = def.fields.get(key).filter(|f| !f.removed) else {
                continue;
            };
            let Some(value) = field.kind.as_ref().and_then(|k| FieldValue::read(k, value)) else {
                continue;
            };
            let of_type = &def.key;
            self.add(
                &format!("field/{key}"),
                &format!("field/{of_type}/{key}"),
                |w| w,
            );
            let entry = match &value {
                FieldValue::Choice(entry) => entry.to_string(),
                FieldValue::YesNo(yes) => yes.to_string(),
                _ => continue,
            };
            self.add(
                &format!("value/{key}/{entry}"),
                &format!("value/{of_type}/{key}/{entry}"),
                |w| w,
            );
        }
    }
}

/// Round to one digit, a half away from zero, where a half is what it looks like in decimal:
/// 0.15 is 0.2 although the double is a little below. The reference engine rounds this way.
fn round(x: f64) -> f64 {
    let size = x.abs();
    let mut tenths = (size * 10.0).floor();
    // The product may have been rounded down.
    if size >= (tenths + 1.0) / 10.0 {
        tenths += 1.0;
    }
    if size >= (tenths + 0.5) / 10.0 {
        tenths += 1.0;
    }
    // Adding zero makes 0 of −0.
    (tenths / 10.0).copysign(x) + 0.0
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_half_is_rounded_as_it_is_written() {
        for (x, rounded) in [
            (0.15, 0.2),
            (0.25, 0.3),
            (1.05, 1.1),
            (2.35, 2.4),
            (-0.35, -0.4),
            (0.449_999, 0.4),
            (-0.04, 0.0),
            (22.95, 23.0),
        ] {
            assert_eq!(round(x).to_bits(), f64::to_bits(rounded), "{x}");
        }
    }

    proptest! {
        /// For every number of thousandths the result is the one of rounding the decimal digits.
        #[test]
        fn rounding_follows_the_decimal_digits(thousandths in -9_000_000_i32..9_000_000) {
            let size = thousandths.abs();
            let tenths = (size + 50) / 100;
            let expected = f64::from(tenths * thousandths.signum()) / 10.0;
            let rounded = round(f64::from(thousandths) / 1000.0);
            prop_assert_eq!(rounded.to_bits(), (expected + 0.0).to_bits());
        }
    }
}
