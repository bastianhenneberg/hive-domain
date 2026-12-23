//! `RRULE` (RFC 5545 §3.3.10), the part this crate expands.
//!
//! Supported: `FREQ=DAILY|WEEKLY|MONTHLY|YEARLY`, `INTERVAL`, `COUNT`, `UNTIL`, `BYDAY` (with
//! ordinals for MONTHLY and YEARLY with `BYMONTH`), `BYMONTHDAY`, `BYMONTH`, `WKST`. Any other
//! part is kept word for word (the rule text is stored as written) and listed in
//! [`RecurrenceRule::unsupported`]; such a rule is not guessed at when expanding.

use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;

use hive_time::TimeValue;
use jiff::civil::Weekday;

/// How often a series repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Frequency {
    /// Every day.
    Daily,
    /// Every week.
    Weekly,
    /// Every month.
    Monthly,
    /// Every year.
    Yearly,
}

/// Where a series ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleEnd {
    /// Never.
    Forever,
    /// After this many occurrences (the first included).
    Count(NonZeroU32),
    /// With the last occurrence on or before this time (`UNTIL`, inclusive).
    Until(TimeValue),
}

/// A weekday, optionally the n-th of the month (`2MO`, `-1FR`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DayRule {
    /// `Some(2)` = second, `Some(-1)` = last; `None` = every such weekday.
    pub nth: Option<i8>,
    /// The weekday.
    pub weekday: Weekday,
}

/// A rule that cannot be read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RuleError {
    /// `FREQ` is missing or unknown.
    #[error("the rule has no supported FREQ")]
    Frequency,
    /// A part has an invalid value.
    #[error("invalid value in rule part {0}")]
    Part(String),
    /// `COUNT` and `UNTIL` together (RFC 5545 forbids it).
    #[error("COUNT and UNTIL together")]
    CountAndUntil,
}

/// A recurrence rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecurrenceRule {
    /// `FREQ`.
    pub frequency: Frequency,
    /// `INTERVAL` (1 when missing).
    pub interval: NonZeroU32,
    /// `COUNT` or `UNTIL`.
    pub end: RuleEnd,
    /// `BYDAY`.
    pub by_day: Vec<DayRule>,
    /// `BYMONTHDAY` (1…31 or −31…−1).
    pub by_month_day: Vec<i8>,
    /// `BYMONTH` (1…12).
    pub by_month: Vec<i8>,
    /// `BYSETPOS` (±1…366): which of each period's dates to keep, negative from the end.
    pub by_set_pos: Vec<i16>,
    /// `WKST` (Monday when missing).
    pub week_start: Weekday,
    /// Parts this crate does not expand, as written (`BYWEEKNO=20` …).
    pub unsupported: Vec<String>,
    text: String,
}

fn weekday(s: &str) -> Option<Weekday> {
    Some(match s {
        "MO" => Weekday::Monday,
        "TU" => Weekday::Tuesday,
        "WE" => Weekday::Wednesday,
        "TH" => Weekday::Thursday,
        "FR" => Weekday::Friday,
        "SA" => Weekday::Saturday,
        "SU" => Weekday::Sunday,
        _ => return None,
    })
}

fn weekday_text(w: Weekday) -> &'static str {
    match w {
        Weekday::Monday => "MO",
        Weekday::Tuesday => "TU",
        Weekday::Wednesday => "WE",
        Weekday::Thursday => "TH",
        Weekday::Friday => "FR",
        Weekday::Saturday => "SA",
        Weekday::Sunday => "SU",
    }
}

fn number<T: FromStr>(part: &str, v: &str) -> Result<T, RuleError> {
    v.parse().map_err(|_| RuleError::Part(part.to_owned()))
}

impl RecurrenceRule {
    /// A rule with only a frequency (every day/week/month/year, forever).
    #[must_use]
    pub fn new(frequency: Frequency) -> Self {
        let mut r = Self {
            frequency,
            interval: NonZeroU32::MIN,
            end: RuleEnd::Forever,
            by_day: Vec::new(),
            by_month_day: Vec::new(),
            by_month: Vec::new(),
            by_set_pos: Vec::new(),
            week_start: Weekday::Monday,
            unsupported: Vec::new(),
            text: String::new(),
        };
        r.text = r.render();
        r
    }

    /// Every `n`-th period.
    #[must_use]
    pub fn every(mut self, n: NonZeroU32) -> Self {
        self.interval = n;
        self.text = self.render();
        self
    }

    /// Ends as given.
    #[must_use]
    pub fn ending(mut self, end: RuleEnd) -> Self {
        self.end = end;
        self.text = self.render();
        self
    }

    /// On these weekdays.
    #[must_use]
    pub fn on_days(mut self, days: Vec<DayRule>) -> Self {
        self.by_day = days;
        self.text = self.render();
        self
    }

    /// On these days of the month.
    #[must_use]
    pub fn on_month_days(mut self, days: Vec<i8>) -> Self {
        self.by_month_day = days;
        self.text = self.render();
        self
    }

    /// In these months.
    #[must_use]
    pub fn in_months(mut self, months: Vec<i8>) -> Self {
        self.by_month = months;
        self.text = self.render();
        self
    }

    /// Only these positions of each period's dates (`BYSETPOS`; `-1` = the last).
    #[must_use]
    pub fn at_positions(mut self, positions: Vec<i16>) -> Self {
        self.by_set_pos = positions;
        self.text = self.render();
        self
    }

    /// Why this crate does not expand the rule: parts it does not know, and combinations it
    /// does not expand. Empty = supported.
    #[must_use]
    pub fn not_expanded(&self) -> Vec<String> {
        let mut out = self.unsupported.clone();
        let ordinal = self.by_day.iter().any(|d| d.nth.is_some());
        if ordinal && matches!(self.frequency, Frequency::Daily | Frequency::Weekly) {
            out.push("BYDAY with ordinal".to_owned());
        }
        if self.frequency == Frequency::Yearly
            && !self.by_day.is_empty()
            && self.by_month.is_empty()
        {
            out.push("BYDAY in YEARLY without BYMONTH".to_owned());
        }
        out
    }

    fn render(&self) -> String {
        let mut parts = vec![format!(
            "FREQ={}",
            match self.frequency {
                Frequency::Daily => "DAILY",
                Frequency::Weekly => "WEEKLY",
                Frequency::Monthly => "MONTHLY",
                Frequency::Yearly => "YEARLY",
            }
        )];
        if self.interval.get() > 1 {
            parts.push(format!("INTERVAL={}", self.interval));
        }
        match &self.end {
            RuleEnd::Forever => {}
            RuleEnd::Count(n) => parts.push(format!("COUNT={n}")),
            RuleEnd::Until(t) => parts.push(format!("UNTIL={}", t.to_ical().value)),
        }
        if !self.by_day.is_empty() {
            let days: Vec<String> = self
                .by_day
                .iter()
                .map(|d| match d.nth {
                    Some(n) => format!("{n}{}", weekday_text(d.weekday)),
                    None => weekday_text(d.weekday).to_owned(),
                })
                .collect();
            parts.push(format!("BYDAY={}", days.join(",")));
        }
        let list = |v: &[i8]| {
            v.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        };
        if !self.by_month_day.is_empty() {
            parts.push(format!("BYMONTHDAY={}", list(&self.by_month_day)));
        }
        if !self.by_month.is_empty() {
            parts.push(format!("BYMONTH={}", list(&self.by_month)));
        }
        if !self.by_set_pos.is_empty() {
            let pos: Vec<String> = self.by_set_pos.iter().map(ToString::to_string).collect();
            parts.push(format!("BYSETPOS={}", pos.join(",")));
        }
        if self.week_start != Weekday::Monday {
            parts.push(format!("WKST={}", weekday_text(self.week_start)));
        }
        parts.extend(self.unsupported.iter().cloned());
        parts.join(";")
    }
}

impl fmt::Display for RecurrenceRule {
    /// The rule as written (parsed text) or as built.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl FromStr for RecurrenceRule {
    type Err = RuleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut r = Self::new(Frequency::Daily);
        let mut freq = None;
        let mut count = None;
        let mut until = None;
        for part in s.split(';').filter(|p| !p.is_empty()) {
            let (name, value) = part
                .split_once('=')
                .ok_or_else(|| RuleError::Part(part.to_owned()))?;
            let name = name.to_ascii_uppercase();
            let value = value.to_ascii_uppercase();
            match name.as_str() {
                "FREQ" => {
                    freq = Some(match value.as_str() {
                        "DAILY" => Frequency::Daily,
                        "WEEKLY" => Frequency::Weekly,
                        "MONTHLY" => Frequency::Monthly,
                        "YEARLY" => Frequency::Yearly,
                        _ => return Err(RuleError::Frequency),
                    });
                }
                "INTERVAL" => r.interval = number(&name, &value)?,
                "COUNT" => count = Some(number::<NonZeroU32>(&name, &value)?),
                "UNTIL" => {
                    until = Some(
                        TimeValue::from_ical(&value, value.len() == 8, None)
                            .map_err(|_| RuleError::Part(name.clone()))?,
                    );
                }
                "BYDAY" => {
                    for d in value.split(',') {
                        let (n, w) = d.split_at(d.len().saturating_sub(2));
                        let weekday = weekday(w).ok_or_else(|| RuleError::Part(name.clone()))?;
                        let nth = if n.is_empty() {
                            None
                        } else {
                            let n: i8 = number(&name, n.trim_start_matches('+'))?;
                            if n == 0 || !(-53..=53).contains(&n) {
                                return Err(RuleError::Part(name));
                            }
                            Some(n)
                        };
                        r.by_day.push(DayRule { nth, weekday });
                    }
                }
                "BYMONTHDAY" => {
                    for d in value.split(',') {
                        let d: i8 = number(&name, d)?;
                        if d == 0 || !(-31..=31).contains(&d) {
                            return Err(RuleError::Part(name));
                        }
                        r.by_month_day.push(d);
                    }
                }
                "BYMONTH" => {
                    for m in value.split(',') {
                        let m: i8 = number(&name, m)?;
                        if !(1..=12).contains(&m) {
                            return Err(RuleError::Part(name));
                        }
                        r.by_month.push(m);
                    }
                }
                "BYSETPOS" => {
                    for p in value.split(',') {
                        let p: i16 = number(&name, p)?;
                        if p == 0 || !(-366..=366).contains(&p) {
                            return Err(RuleError::Part(name));
                        }
                        r.by_set_pos.push(p);
                    }
                }
                "WKST" => r.week_start = weekday(&value).ok_or(RuleError::Part(name))?,
                _ => r.unsupported.push(part.to_owned()),
            }
        }
        r.frequency = freq.ok_or(RuleError::Frequency)?;
        r.end = match (count, until) {
            (Some(_), Some(_)) => return Err(RuleError::CountAndUntil),
            (Some(n), None) => RuleEnd::Count(n),
            (None, Some(t)) => RuleEnd::Until(t),
            (None, None) => RuleEnd::Forever,
        };
        s.clone_into(&mut r.text);
        Ok(r)
    }
}
