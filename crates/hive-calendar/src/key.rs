//! Occurrence keys: which occurrence of a series an exception, a cancellation or an added date
//! belongs to.

use std::fmt;
use std::str::FromStr;

use hive_time::TimeValue;
use jiff::civil;

/// The original start of one occurrence, as in `RECURRENCE-ID`/`EXDATE`, without the zone name:
/// `20270323` (whole day), `20270323T090000` (wall clock in the series' zone, or floating),
/// `20270323T080000Z` (UTC). It is part of document keys, so it has no `/`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OccurrenceKey(String);

/// Text that is not an occurrence key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid occurrence key")]
pub struct KeyError;

/// What an occurrence key names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyKind {
    Date(civil::Date),
    Local(civil::DateTime),
    Utc(civil::DateTime),
}

const DT: &str = "%Y%m%dT%H%M%S";

impl OccurrenceKey {
    /// The key of an occurrence that starts at `start`.
    #[must_use]
    pub fn of(start: &TimeValue) -> Self {
        Self(match start {
            TimeValue::Date(d) => d.strftime("%Y%m%d").to_string(),
            TimeValue::Floating(dt) | TimeValue::Zoned { local: dt, .. } => {
                dt.strftime(DT).to_string()
            }
            TimeValue::Utc(dt) => format!("{}Z", dt.strftime(DT)),
        })
    }

    /// The key text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn kind(&self) -> KeyKind {
        // Only ever built from valid text (`of`, `from_str`).
        if let Some(v) = self.0.strip_suffix('Z')
            && let Ok(dt) = civil::DateTime::strptime(DT, v)
        {
            return KeyKind::Utc(dt);
        }
        if let Ok(dt) = civil::DateTime::strptime(DT, &self.0) {
            return KeyKind::Local(dt);
        }
        KeyKind::Date(civil::Date::strptime("%Y%m%d", &self.0).unwrap_or_default())
    }

    /// The local calendar date the key names (for `Utc` the UTC date).
    pub(crate) fn date(&self) -> civil::Date {
        match self.kind() {
            KeyKind::Date(d) => d,
            KeyKind::Local(dt) | KeyKind::Utc(dt) => dt.date(),
        }
    }

    /// As a time value of a series that starts at `series_start` (same zone, for export).
    #[must_use]
    pub fn to_time(&self, series_start: &TimeValue) -> TimeValue {
        match (self.kind(), series_start) {
            (KeyKind::Date(d), _) => TimeValue::Date(d),
            (KeyKind::Utc(dt), _) => TimeValue::Utc(dt),
            (KeyKind::Local(dt), TimeValue::Zoned { tzid, .. }) => TimeValue::Zoned {
                local: dt,
                tzid: tzid.clone(),
            },
            (KeyKind::Local(dt), _) => TimeValue::Floating(dt),
        }
    }
}

impl fmt::Display for OccurrenceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for OccurrenceKey {
    type Err = KeyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let ok = match s.len() {
            8 => civil::Date::strptime("%Y%m%d", s).is_ok(),
            15 => civil::DateTime::strptime(DT, s).is_ok(),
            16 => s
                .strip_suffix('Z')
                .is_some_and(|v| civil::DateTime::strptime(DT, v).is_ok()),
            _ => false,
        };
        if ok {
            Ok(Self(s.to_owned()))
        } else {
            Err(KeyError)
        }
    }
}
