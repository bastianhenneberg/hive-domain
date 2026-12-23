//! Occurrences of events in a time window (week or month view).
//!
//! Occurrences are made in the **wall clock** of the series' zone (date + time of day) and only
//! then turned into instants, with RFC 5545 §3.3.5 for the switch to and from summer time: a
//! time in the gap moves forward by the gap, a time that occurs twice is the earlier one. A
//! meeting at 09:00–10:00 stays at 09:00–10:00 across the switch.
//!
//! The zone rules come from the caller ([`TimeZones`]); this crate reads no files. An event
//! whose zone the caller does not know is reported in [`Expansion::problems`], never guessed.

use std::collections::{BTreeMap, BTreeSet};

use hive_sync::envelope::DocumentId;
use hive_time::TimeValue;
use jiff::civil::{self, Weekday};
use jiff::tz::{TimeZone, TimeZoneDatabase};
use jiff::{Span, Timestamp, ToSpan, Unit};

use crate::event::{Event, EventEnd, EventStatus, Override};
use crate::key::{KeyKind, OccurrenceKey};
use crate::rule::{DayRule, Frequency, RecurrenceRule, RuleEnd};

/// Periods in a row without an occurrence before a rule counts as yielding nothing. The
/// longest real gap is a leap day across a century (`FREQ=DAILY;BYMONTH=2;BYMONTHDAY=29`,
/// eight years ≈ 2 922 days).
const EMPTY_PERIODS_MAX: u32 = 4_000;

/// Zone rules by name (`Europe/Berlin`), from the caller.
pub trait TimeZones {
    /// The zone, or `None` if unknown.
    fn get(&self, tzid: &str) -> Option<TimeZone>;
}

impl TimeZones for TimeZoneDatabase {
    fn get(&self, tzid: &str) -> Option<TimeZone> {
        TimeZoneDatabase::get(self, tzid).ok()
    }
}

impl TimeZones for BTreeMap<String, TimeZone> {
    fn get(&self, tzid: &str) -> Option<TimeZone> {
        BTreeMap::get(self, tzid).cloned()
    }
}

/// The time span to show, `[from, to)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    /// First instant.
    pub from: Timestamp,
    /// First instant after.
    pub to: Timestamp,
}

/// When one occurrence takes place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OccurrenceSpan {
    /// Whole days, both inclusive.
    AllDay {
        /// First day.
        first: civil::Date,
        /// Last day.
        last: civil::Date,
    },
    /// A time span.
    Timed {
        /// Start.
        start: Timestamp,
        /// End (equal to the start for a moment).
        end: Timestamp,
    },
}

/// One occurrence to show.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Occurrence {
    /// The event.
    pub event: DocumentId,
    /// Which occurrence of a series (`None` for a single event).
    pub key: Option<OccurrenceKey>,
    /// When.
    pub when: OccurrenceSpan,
    /// Title (of the exception if changed).
    pub title: String,
    /// Location.
    pub location: String,
    /// Status.
    pub status: Option<EventStatus>,
    /// This occurrence has its own changes.
    pub overridden: bool,
    /// An exception whose occurrence the series no longer has (e.g. the series moved to
    /// another weekday). Shown anyway rather than dropped.
    pub detached: bool,
}

/// Why an event could not be expanded (fully).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProblemKind {
    /// The caller does not know this zone. Not guessed as UTC.
    UnknownTimeZone(String),
    /// The rule has parts this crate does not expand; only the first occurrence is shown.
    UnsupportedRule(Vec<String>),
    /// The rule found no occurrence in a long run of periods (e.g. 30 February).
    RuleYieldsNothing,
    /// The event has no readable start.
    NoStart,
}

/// A problem with one event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpandProblem {
    /// The event.
    pub event: DocumentId,
    /// What.
    pub kind: ProblemKind,
}

/// Result of [`expand`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Expansion {
    /// Occurrences in the window, sorted by start.
    pub occurrences: Vec<Occurrence>,
    /// Events that could not be expanded (fully).
    pub problems: Vec<ExpandProblem>,
    /// More occurrences than `limit`: the list is cut, never silently.
    pub truncated: bool,
}

/// The frame an event lives in: its zone for wall clock → instant.
struct Frame {
    tz: TimeZone,
    all_day: bool,
}

impl Frame {
    fn instant(&self, dt: civil::DateTime) -> Option<Timestamp> {
        self.tz.to_ambiguous_timestamp(dt).compatible().ok()
    }

    fn local(&self, t: Timestamp) -> civil::DateTime {
        self.tz.to_datetime(t)
    }
}

/// A generated occurrence in the frame's wall clock.
#[derive(Clone, Copy, Debug)]
struct Slot {
    local: civil::DateTime,
}

fn offset_from(week_start: Weekday, day: Weekday) -> i64 {
    i64::from(day.since(week_start))
}

fn month_days(first: civil::Date, rule: &RecurrenceRule, default_day: i8) -> Vec<civil::Date> {
    let dim = first.days_in_month();
    let day_of = |d: i8| -> Option<civil::Date> {
        let n = if d < 0 { dim + 1 + d } else { d };
        (1..=dim)
            .contains(&n)
            .then(|| first.with().day(n).build().ok())
            .flatten()
    };
    let weekday_match = |date: civil::Date, r: &DayRule| -> bool {
        if date.weekday() != r.weekday {
            return false;
        }
        match r.nth {
            None => true,
            Some(n) if n > 0 => (date.day() - 1) / 7 + 1 == n,
            Some(n) => (dim - date.day()) / 7 + 1 == -n,
        }
    };
    let mut out: Vec<civil::Date> = if rule.by_month_day.is_empty() {
        if rule.by_day.is_empty() {
            day_of(default_day).into_iter().collect()
        } else {
            (1..=dim)
                .filter_map(day_of)
                .filter(|d| rule.by_day.iter().any(|r| weekday_match(*d, r)))
                .collect()
        }
    } else {
        rule.by_month_day
            .iter()
            .filter_map(|d| day_of(*d))
            .filter(|d| rule.by_day.is_empty() || rule.by_day.iter().any(|r| weekday_match(*d, r)))
            .collect()
    };
    out.sort();
    out.dedup();
    out
}

/// Candidate dates of period `n` (sorted).
fn period_dates(rule: &RecurrenceRule, start: civil::Date, n: i64) -> Option<Vec<civil::Date>> {
    let step = i64::from(rule.interval.get()) * n;
    let in_month = |d: &civil::Date| rule.by_month.is_empty() || rule.by_month.contains(&d.month());
    let dates = match rule.frequency {
        Frequency::Daily => {
            let d = start.checked_add(step.days()).ok()?;
            let ok = in_month(&d)
                && (rule.by_month_day.is_empty()
                    || rule.by_month_day.iter().any(|m| {
                        let dim = d.days_in_month();
                        (if *m < 0 { dim + 1 + m } else { *m }) == d.day()
                    }))
                && (rule.by_day.is_empty() || rule.by_day.iter().any(|r| r.weekday == d.weekday()));
            if ok { vec![d] } else { Vec::new() }
        }
        Frequency::Weekly => {
            let week0 = start
                .checked_sub(offset_from(rule.week_start, start.weekday()).days())
                .ok()?;
            let week = week0.checked_add((step * 7).days()).ok()?;
            let days: Vec<Weekday> = if rule.by_day.is_empty() {
                vec![start.weekday()]
            } else {
                rule.by_day.iter().map(|r| r.weekday).collect()
            };
            let mut v: Vec<civil::Date> = days
                .into_iter()
                .filter_map(|w| {
                    week.checked_add(offset_from(rule.week_start, w).days())
                        .ok()
                })
                .filter(in_month)
                .collect();
            v.sort();
            v.dedup();
            v
        }
        Frequency::Monthly => {
            let first = start.first_of_month().checked_add(step.months()).ok()?;
            if in_month(&first) {
                month_days(first, rule, start.day())
            } else {
                Vec::new()
            }
        }
        Frequency::Yearly => {
            let year = start.year().checked_add(i16::try_from(step).ok()?)?;
            let months: Vec<i8> = if rule.by_month.is_empty() {
                vec![start.month()]
            } else {
                rule.by_month.clone()
            };
            let mut v = Vec::new();
            for m in months {
                let first = civil::Date::new(year, m, 1).ok()?;
                v.extend(month_days(first, rule, start.day()));
            }
            v.sort();
            v
        }
    };
    Some(at_positions(dates, &rule.by_set_pos))
}

/// `BYSETPOS`: keep the dates at these 1-based positions of the period's sorted set, negative
/// from the end (`-1` = the last). No positions = all dates.
fn at_positions(mut dates: Vec<civil::Date>, positions: &[i16]) -> Vec<civil::Date> {
    if positions.is_empty() {
        return dates;
    }
    dates.sort();
    dates.dedup();
    let len = dates.len();
    let mut picked: Vec<civil::Date> = positions
        .iter()
        .filter_map(|&p| {
            let index = if p > 0 {
                usize::try_from(p - 1).ok()
            } else {
                len.checked_sub(usize::from(p.unsigned_abs()))
            }?;
            dates.get(index).copied()
        })
        .collect();
    picked.sort();
    picked.dedup();
    picked
}

/// Whether a slot is past the rule's `UNTIL`.
fn past_until(until: &TimeValue, slot: civil::DateTime, frame: &Frame) -> bool {
    match until {
        TimeValue::Date(d) => slot.date() > *d,
        TimeValue::Utc(u) => match (frame.instant(slot), TimeZone::UTC.to_timestamp(*u).ok()) {
            (Some(s), Some(u)) => s > u,
            _ => false,
        },
        TimeValue::Floating(u) | TimeValue::Zoned { local: u, .. } => slot > *u,
    }
}

/// Generate the series' slots in wall clock until `bound` (a local date), the first slot
/// (DTSTART) always included. `Err` = the rule yields nothing for a long run.
fn generate(
    start: civil::DateTime,
    rule: Option<&RecurrenceRule>,
    frame: &Frame,
    bound: civil::Date,
) -> Result<Vec<Slot>, ProblemKind> {
    let mut out = vec![Slot { local: start }];
    let Some(rule) = rule else {
        return Ok(out);
    };
    let mut count: u32 = 1;
    let mut empty: u32 = 0;
    let mut n: i64 = 0;
    loop {
        let Some(dates) = period_dates(rule, start.date(), n) else {
            return Ok(out);
        };
        n += 1;
        let mut hit = false;
        for d in dates {
            let slot = d.to_datetime(start.time());
            if slot <= start {
                hit = true;
                continue;
            }
            if let RuleEnd::Count(c) = rule.end
                && count >= c.get()
            {
                return Ok(out);
            }
            if let RuleEnd::Until(u) = &rule.end
                && past_until(u, slot, frame)
            {
                return Ok(out);
            }
            if d > bound {
                return Ok(out);
            }
            out.push(Slot { local: slot });
            count += 1;
            hit = true;
        }
        if hit {
            empty = 0;
        } else {
            empty += 1;
            if empty >= EMPTY_PERIODS_MAX {
                return Err(ProblemKind::RuleYieldsNothing);
            }
        }
    }
}

/// Wall clock length of an occurrence.
enum Length {
    Days(i64),
    Span(Span),
    Exact(jiff::SignedDuration),
    Moment,
}

fn length(event: &Event, start: &TimeValue, frame: &Frame, zones: &impl TimeZones) -> Length {
    match (&event.end, start) {
        (EventEnd::Open, TimeValue::Date(_)) => Length::Days(1),
        (EventEnd::Open, _) => Length::Moment,
        (EventEnd::For(d), _) => {
            if frame.all_day {
                let days = d.span().total(Unit::Day).map_or(1.0, f64::ceil);
                #[expect(clippy::cast_possible_truncation, reason = "days of an event")]
                Length::Days((days as i64).max(1))
            } else {
                Length::Span(d.span())
            }
        }
        (EventEnd::At(TimeValue::Date(e)), TimeValue::Date(s)) => {
            Length::Days(i64::from((*e - *s).get_days()).max(1))
        }
        (EventEnd::At(end), begin) => match (end, begin) {
            (TimeValue::Floating(to), TimeValue::Floating(from))
            | (TimeValue::Utc(to), TimeValue::Utc(from)) => wall(*from, *to),
            (
                TimeValue::Zoned {
                    local: to,
                    tzid: zone_to,
                },
                TimeValue::Zoned {
                    local: from,
                    tzid: zone_from,
                },
            ) if zone_to == zone_from => wall(*from, *to),
            _ => match (instant(begin, frame, zones), instant(end, frame, zones)) {
                (Some(from), Some(to)) if to > from => Length::Exact(to.duration_since(from)),
                _ => Length::Moment,
            },
        },
    }
}

fn wall(a: civil::DateTime, b: civil::DateTime) -> Length {
    if b <= a {
        return Length::Moment;
    }
    b.since((Unit::Day, a)).map_or(Length::Moment, Length::Span)
}

fn instant(t: &TimeValue, frame: &Frame, zones: &impl TimeZones) -> Option<Timestamp> {
    match t {
        TimeValue::Date(d) => frame.instant(d.to_datetime(civil::Time::midnight())),
        TimeValue::Floating(dt) => frame.instant(*dt),
        TimeValue::Utc(dt) => TimeZone::UTC.to_timestamp(*dt).ok(),
        TimeValue::Zoned { local, tzid } => zones
            .get(tzid)?
            .to_ambiguous_timestamp(*local)
            .compatible()
            .ok(),
    }
}

/// The slot `t` names in the frame's wall clock.
fn local_of(
    t: &TimeValue,
    frame: &Frame,
    zones: &impl TimeZones,
    time: civil::Time,
) -> Option<civil::DateTime> {
    match t {
        TimeValue::Date(d) => Some(d.to_datetime(time)),
        TimeValue::Floating(dt) => Some(*dt),
        TimeValue::Zoned { local, tzid } => match zones.get(tzid) {
            Some(tz) if tz == frame.tz => Some(*local),
            Some(tz) => Some(frame.local(tz.to_ambiguous_timestamp(*local).compatible().ok()?)),
            None => None,
        },
        TimeValue::Utc(_) => Some(frame.local(instant(t, frame, zones)?)),
    }
}

/// Which generated slot a key names: exact (wall clock, UTC instant, whole day), else the
/// single slot on the key's local date that no other key took. `None` = detached.
fn match_keys<'k>(
    keys: impl Iterator<Item = &'k OccurrenceKey>,
    slots: &[Slot],
    frame: &Frame,
) -> BTreeMap<OccurrenceKey, usize> {
    let keys: Vec<&OccurrenceKey> = keys.collect();
    let mut out = BTreeMap::new();
    let mut taken = BTreeSet::new();
    let mut rest = Vec::new();
    for k in keys {
        let exact = slots.iter().position(|s| match k.kind() {
            KeyKind::Date(d) => frame.all_day && s.local.date() == d,
            KeyKind::Local(dt) => s.local == dt,
            KeyKind::Utc(dt) => TimeZone::UTC.to_timestamp(dt).ok() == frame.instant(s.local),
        });
        match exact {
            Some(i) if taken.insert(i) => {
                out.insert(k.clone(), i);
            }
            _ => rest.push(k),
        }
    }
    for k in rest {
        let date = k.date();
        let on_day: Vec<usize> = slots
            .iter()
            .enumerate()
            .filter(|(i, s)| s.local.date() == date && !taken.contains(i))
            .map(|(i, _)| i)
            .collect();
        if let [i] = on_day[..] {
            taken.insert(i);
            out.insert(k.clone(), i);
        }
    }
    out
}

fn key_of(local: civil::DateTime, start: &TimeValue, frame: &Frame) -> OccurrenceKey {
    match start {
        TimeValue::Date(_) => OccurrenceKey::of(&TimeValue::Date(local.date())),
        TimeValue::Utc(_) => match frame.instant(local) {
            Some(t) => OccurrenceKey::of(&TimeValue::Utc(TimeZone::UTC.to_datetime(t))),
            None => OccurrenceKey::of(&TimeValue::Floating(local)),
        },
        _ => OccurrenceKey::of(&TimeValue::Floating(local)),
    }
}

fn span_of(local: civil::DateTime, len: &Length, frame: &Frame) -> Option<OccurrenceSpan> {
    if frame.all_day {
        let days = match len {
            Length::Days(d) => *d,
            _ => 1,
        };
        let first = local.date();
        let last = first.checked_add((days - 1).days()).ok()?;
        return Some(OccurrenceSpan::AllDay { first, last });
    }
    let start = frame.instant(local)?;
    let end = match len {
        Length::Moment => start,
        Length::Days(d) => frame.instant(local.checked_add(d.days()).ok()?)?,
        Length::Span(s) => start
            .to_zoned_datetime(frame.tz.clone())
            .checked_add(*s)
            .ok()?
            .timestamp(),
        Length::Exact(d) => start.checked_add(*d).ok()?,
    };
    Some(OccurrenceSpan::Timed { start, end })
}

fn overlaps(span: &OccurrenceSpan, window: Window, view_tz: &TimeZone) -> bool {
    match span {
        OccurrenceSpan::Timed { start, end } => {
            if start == end {
                *start >= window.from && *start < window.to
            } else {
                *start < window.to && *end > window.from
            }
        }
        OccurrenceSpan::AllDay { first, last } => {
            let from = view_tz.to_datetime(window.from).date();
            let to = window
                .to
                .checked_sub(1.nanosecond())
                .map_or(from, |t| view_tz.to_datetime(t).date());
            *first <= to && *last >= from
        }
    }
}

fn sort_key(o: &Occurrence, view_tz: &TimeZone) -> (Timestamp, DocumentId) {
    let t = match &o.when {
        OccurrenceSpan::Timed { start, .. } => *start,
        OccurrenceSpan::AllDay { first, .. } => view_tz
            .to_ambiguous_timestamp(first.to_datetime(civil::Time::midnight()))
            .compatible()
            .unwrap_or(Timestamp::MIN),
    };
    (t, o.event)
}

/// Occurrences of `events` in `window`, sorted by start (whole days at the start of their
/// first day in `view_tz`). Events in the trash are left out. Floating times and whole days
/// are shown in `view_tz`. At most `limit` occurrences; more sets [`Expansion::truncated`].
#[must_use]
pub fn expand(
    events: &[Event],
    window: Window,
    view_tz: &TimeZone,
    zones: &impl TimeZones,
    limit: usize,
) -> Expansion {
    let mut result = Expansion::default();
    for event in events.iter().filter(|e| e.deleted_at.is_none()) {
        if let Err(kind) = expand_one(event, window, view_tz, zones, &mut result.occurrences) {
            result.problems.push(ExpandProblem {
                event: event.id,
                kind,
            });
        }
    }
    result.occurrences.sort_by_key(|o| sort_key(o, view_tz));
    if result.occurrences.len() > limit {
        result.occurrences.truncate(limit);
        result.truncated = true;
    }
    result
}

#[expect(
    clippy::too_many_lines,
    reason = "one pass: generate, cancel, add, change, place"
)]
fn expand_one(
    event: &Event,
    window: Window,
    view_tz: &TimeZone,
    zones: &impl TimeZones,
    out: &mut Vec<Occurrence>,
) -> Result<(), ProblemKind> {
    let start = event.start.as_ref().ok_or(ProblemKind::NoStart)?;
    let frame = match start {
        TimeValue::Zoned { tzid, .. } => Frame {
            tz: zones
                .get(tzid)
                .ok_or_else(|| ProblemKind::UnknownTimeZone(tzid.clone()))?,
            all_day: false,
        },
        TimeValue::Utc(_) => Frame {
            tz: TimeZone::UTC,
            all_day: false,
        },
        TimeValue::Floating(_) => Frame {
            tz: view_tz.clone(),
            all_day: false,
        },
        TimeValue::Date(_) => Frame {
            tz: view_tz.clone(),
            all_day: true,
        },
    };
    let start_local = match start {
        TimeValue::Date(d) => d.to_datetime(civil::Time::midnight()),
        TimeValue::Floating(dt) | TimeValue::Zoned { local: dt, .. } | TimeValue::Utc(dt) => *dt,
    };
    let mut problem = None;
    let rule = match (&event.rule, &event.rule_text) {
        (Some(r), _) if r.not_expanded().is_empty() => Some(r),
        (Some(r), _) => {
            problem = Some(ProblemKind::UnsupportedRule(r.not_expanded()));
            None
        }
        (None, Some(text)) => {
            problem = Some(ProblemKind::UnsupportedRule(vec![text.clone()]));
            None
        }
        (None, None) => None,
    };
    let recurring = rule.is_some() || !event.rdates.is_empty();
    // Generate far enough for the window and for every exception's original date.
    let window_end = frame.local(window.to).date();
    let bound = event
        .overrides
        .keys()
        .chain(event.exdates.iter())
        .map(OccurrenceKey::date)
        .fold(window_end, std::cmp::max)
        .checked_add(1.day())
        .unwrap_or(window_end);
    let mut slots = match generate(start_local, rule, &frame, bound) {
        Ok(s) => s,
        Err(p) => {
            problem = Some(p);
            vec![Slot { local: start_local }]
        }
    };
    for k in &event.rdates {
        let t = k.to_time(start);
        if let Some(local) = local_of(&t, &frame, zones, start_local.time())
            && !slots.iter().any(|s| s.local == local)
        {
            slots.push(Slot { local });
        }
    }
    slots.sort_by_key(|s| s.local);
    let cancelled: BTreeSet<usize> = match_keys(event.exdates.iter(), &slots, &frame)
        .into_values()
        .collect();
    let changed = match_keys(event.overrides.keys(), &slots, &frame);
    let by_slot: BTreeMap<usize, &OccurrenceKey> = changed.iter().map(|(k, i)| (*i, k)).collect();
    let mut push = |local: civil::DateTime,
                    key: Option<OccurrenceKey>,
                    ov: Option<&Override>,
                    detached: bool| {
        let (local, len) = match ov.and_then(|o| o.start.as_ref()) {
            Some(moved) => {
                let begin = local_of(moved, &frame, zones, local.time()).unwrap_or(local);
                let len = match ov.and_then(|o| o.end.as_ref()) {
                    Some(end) => match local_of(end, &frame, zones, begin.time()) {
                        Some(to) if frame.all_day => {
                            Length::Days(i64::from((to.date() - begin.date()).get_days()).max(1))
                        }
                        Some(to) => wall(begin, to),
                        None => Length::Moment,
                    },
                    None => length(event, start, &frame, zones),
                };
                (begin, len)
            }
            None => (
                local,
                match ov
                    .and_then(|o| o.end.as_ref())
                    .and_then(|e| local_of(e, &frame, zones, local.time()))
                {
                    Some(b) => wall(local, b),
                    None => length(event, start, &frame, zones),
                },
            ),
        };
        let Some(when) = span_of(local, &len, &frame) else {
            return;
        };
        if !overlaps(&when, window, view_tz) {
            return;
        }
        out.push(Occurrence {
            event: event.id,
            key,
            when,
            title: ov
                .and_then(|o| o.title.clone())
                .unwrap_or_else(|| event.title.clone()),
            location: ov
                .and_then(|o| o.location.clone())
                .unwrap_or_else(|| event.location.clone()),
            status: ov.and_then(|o| o.status).or(event.status),
            overridden: ov.is_some(),
            detached,
        });
    };
    for (i, slot) in slots.iter().enumerate() {
        if cancelled.contains(&i) {
            continue;
        }
        let ov_key = by_slot.get(&i).copied();
        let ov = ov_key.and_then(|k| event.overrides.get(k));
        let key = recurring.then(|| key_of(slot.local, start, &frame));
        push(slot.local, key, ov, false);
    }
    if recurring {
        for (k, ov) in &event.overrides {
            if changed.contains_key(k) {
                continue;
            }
            if let Some(local) = local_of(&k.to_time(start), &frame, zones, start_local.time()) {
                push(local, Some(k.clone()), Some(ov), true);
            }
        }
    }
    problem.map_or(Ok(()), Err)
}

/// For export: which current occurrence each stored key names (exceptions and cancellations
/// whose series moved keep their place). Works without zone rules: wall clock keys only.
pub(crate) fn current_keys(event: &Event) -> BTreeMap<OccurrenceKey, OccurrenceKey> {
    let Some(start) = event.start.as_ref() else {
        return BTreeMap::new();
    };
    let frame = Frame {
        tz: TimeZone::UTC,
        all_day: start.is_date(),
    };
    let start_local = match start {
        TimeValue::Date(d) => d.to_datetime(civil::Time::midnight()),
        TimeValue::Floating(dt) | TimeValue::Zoned { local: dt, .. } | TimeValue::Utc(dt) => *dt,
    };
    let rule = event
        .rule
        .as_ref()
        .filter(|r| r.not_expanded().is_empty())
        .map(|r| r.clone().ending(RuleEnd::Forever));
    let keys: Vec<&OccurrenceKey> = event.overrides.keys().chain(event.exdates.iter()).collect();
    let Some(bound) = keys
        .iter()
        .map(|k| k.date())
        .max()
        .and_then(|d| d.checked_add(1.day()).ok())
    else {
        return BTreeMap::new();
    };
    let Ok(slots) = generate(start_local, rule.as_ref(), &frame, bound) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (k, i) in match_keys(event.overrides.keys(), &slots, &frame)
        .into_iter()
        .chain(match_keys(event.exdates.iter(), &slots, &frame))
    {
        if let Some(slot) = slots.get(i) {
            out.insert(k, key_of(slot.local, start, &frame));
        }
    }
    out
}
