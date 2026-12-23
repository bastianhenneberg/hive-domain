//! Address suggestions for a prefix: pure, no I/O, borrowing the rows instead of copying them.

use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;

use jiff::Timestamp;

use crate::directory::AddressRow;

/// Half-life of the recency weight, in days.
const HALF_LIFE_DAYS: f64 = 30.0;

/// One suggestion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Suggestion<'a> {
    /// The row.
    pub row: &'a AddressRow,
    /// Its score: `(2·sent + received) · 0.5^(age in days / 30)`.
    pub score: f64,
}

struct Ranked<'a>(Suggestion<'a>);

impl Ranked<'_> {
    fn key(&self) -> (f64, Option<Timestamp>, Reverse<&str>) {
        (
            self.0.score,
            self.0.row.last,
            Reverse(self.0.row.address.as_str()),
        )
    }
}

impl PartialEq for Ranked<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Ranked<'_> {}

impl PartialOrd for Ranked<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Ranked<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        let (a, b) = (self.key(), other.key());
        a.0.total_cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    }
}

fn score(row: &AddressRow, now: Timestamp) -> f64 {
    #[expect(clippy::cast_precision_loss, reason = "a ranking weight, not a count")]
    let weight = (2 * row.sent + row.received) as f64;
    let age_days = row.last.map_or(f64::INFINITY, |l| {
        #[expect(clippy::cast_precision_loss, reason = "days for a weight")]
        let ms = (now.as_millisecond() - l.as_millisecond()).max(0) as f64;
        ms / 86_400_000.0
    });
    if weight == 0.0 {
        return 0.0;
    }
    weight * 0.5f64.powf(age_days / HALF_LIFE_DAYS)
}

fn matches(row: &AddressRow, prefix: &str) -> bool {
    row.address.starts_with(prefix)
        || row
            .name_lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w.starts_with(prefix))
}

/// The best `limit` rows for `prefix` (case does not matter): it matches the start of the
/// address (so also the part before `@`) or of a word of the name. Most mails, sent ones
/// counting double, and most recent first; ties by recency, then address. Chooses with a heap of
/// size `limit` instead of sorting everything.
#[must_use]
pub fn suggest<'a>(
    rows: &'a [AddressRow],
    prefix: &str,
    now: Timestamp,
    limit: usize,
) -> Vec<Suggestion<'a>> {
    let prefix = prefix.trim().to_lowercase();
    if prefix.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut heap: BinaryHeap<Reverse<Ranked<'a>>> = BinaryHeap::with_capacity(limit + 1);
    for row in rows.iter().filter(|r| matches(r, &prefix)) {
        heap.push(Reverse(Ranked(Suggestion {
            row,
            score: score(row, now),
        })));
        if heap.len() > limit {
            heap.pop();
        }
    }
    let mut out: Vec<Ranked<'a>> = heap.into_iter().map(|Reverse(r)| r).collect();
    out.sort_by(|a, b| b.cmp(a));
    out.into_iter().map(|r| r.0).collect()
}
