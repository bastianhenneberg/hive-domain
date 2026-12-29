//! Date and time values as iCalendar knows them, shared by `hive-tasks` (due date) and
//! `hive-calendar` (start, end, occurrences).
//!
//! The text form ([`TimeValue`]'s `Display`/`FromStr`) is what the sync documents store. It is
//! frozen: changing it makes stored documents unreadable. `hive-tasks` and `hive-calendar` keep
//! fixtures that would turn red.
//!
//! No time zone database and no I/O: a zone is kept by name. Whoever turns a zoned value into an
//! instant gets the zone rules from its caller ([`TimeZones`]).

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use jiff::civil;
use jiff::tz::{TimeZone, TimeZoneDatabase};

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

/// A date, or a date and time, as in iCalendar.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TimeValue {
    /// A whole day (`VALUE=DATE`).
    Date(civil::Date),
    /// Local time without zone ("floating" in iCalendar): the same wall clock everywhere.
    Floating(civil::DateTime),
    /// Wall clock time in a named zone (`TZID=Europe/Berlin`). The zone is kept by name, not
    /// resolved here. Write it only after [`TimeValue::check`].
    Zoned {
        /// Wall clock time in that zone.
        local: civil::DateTime,
        /// Zone name, e.g. `Europe/Berlin`.
        tzid: String,
    },
    /// UTC (`…Z`).
    Utc(civil::DateTime),
}

/// A text or value that is not a valid [`TimeValue`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TimeError {
    /// The text is not in the document or iCalendar form.
    #[error("invalid date or time")]
    Invalid,
    /// The zone name is empty or contains characters the text form cannot carry.
    #[error("invalid time zone name")]
    InvalidTzid,
}

/// Whether a zone name can be stored: not empty, no control characters, none of `[ ] " ; :`.
#[must_use]
pub fn valid_tzid(s: &str) -> bool {
    !s.is_empty()
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c, '[' | ']' | '"' | ';' | ':'))
}

/// The iCalendar form of a value: the text and the parameters it needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IcalForm<'a> {
    /// The property value, e.g. `20261224T090000`.
    pub value: String,
    /// Needs `VALUE=DATE`.
    pub is_date: bool,
    /// Needs `TZID=…`.
    pub tzid: Option<&'a str>,
}

impl IcalForm<'_> {
    /// The property parameters, in this order: `VALUE=DATE`, `TZID=…`.
    #[must_use]
    pub fn params(&self) -> Vec<(&str, &str)> {
        let mut p = Vec::with_capacity(1);
        if self.is_date {
            p.push(("VALUE", "DATE"));
        }
        if let Some(tz) = self.tzid {
            p.push(("TZID", tz));
        }
        p
    }
}

const DOC_DT: &str = "%Y-%m-%dT%H:%M:%S";
const ICAL_DT: &str = "%Y%m%dT%H%M%S";

impl TimeValue {
    /// Checks what the type cannot: a zoned value's name must survive the text form.
    ///
    /// # Errors
    /// [`TimeError::InvalidTzid`].
    pub fn check(&self) -> Result<(), TimeError> {
        match self {
            Self::Zoned { tzid, .. } if !valid_tzid(tzid) => Err(TimeError::InvalidTzid),
            _ => Ok(()),
        }
    }

    /// Whether this is a whole day.
    #[must_use]
    pub fn is_date(&self) -> bool {
        matches!(self, Self::Date(_))
    }

    /// The calendar date (of the wall clock for times).
    #[must_use]
    pub fn date(&self) -> civil::Date {
        match self {
            Self::Date(d) => *d,
            Self::Floating(dt) | Self::Utc(dt) | Self::Zoned { local: dt, .. } => dt.date(),
        }
    }

    /// The iCalendar value and parameters.
    #[must_use]
    pub fn to_ical(&self) -> IcalForm<'_> {
        match self {
            Self::Date(d) => IcalForm {
                value: d.strftime("%Y%m%d").to_string(),
                is_date: true,
                tzid: None,
            },
            Self::Floating(dt) => IcalForm {
                value: dt.strftime(ICAL_DT).to_string(),
                is_date: false,
                tzid: None,
            },
            Self::Zoned { local, tzid } => IcalForm {
                value: local.strftime(ICAL_DT).to_string(),
                is_date: false,
                tzid: Some(tzid.as_str()),
            },
            Self::Utc(dt) => IcalForm {
                value: format!("{}Z", dt.strftime(ICAL_DT)),
                is_date: false,
                tzid: None,
            },
        }
    }

    /// From an iCalendar value with its parameters (`VALUE=DATE`, `TZID`). A value of eight
    /// digits is a date even without `VALUE=DATE`.
    ///
    /// # Errors
    /// [`TimeError::Invalid`], [`TimeError::InvalidTzid`].
    pub fn from_ical(value: &str, is_date: bool, tzid: Option<&str>) -> Result<Self, TimeError> {
        if is_date || value.len() == 8 {
            return civil::Date::strptime("%Y%m%d", value)
                .map(Self::Date)
                .map_err(|_| TimeError::Invalid);
        }
        if let Some(v) = value.strip_suffix('Z') {
            return civil::DateTime::strptime(ICAL_DT, v)
                .map(Self::Utc)
                .map_err(|_| TimeError::Invalid);
        }
        let local = civil::DateTime::strptime(ICAL_DT, value).map_err(|_| TimeError::Invalid)?;
        match tzid {
            Some(tz) if valid_tzid(tz) => Ok(Self::Zoned {
                local,
                tzid: tz.to_owned(),
            }),
            Some(_) => Err(TimeError::InvalidTzid),
            None => Ok(Self::Floating(local)),
        }
    }
}

impl fmt::Display for TimeValue {
    /// The document form: `2026-12-24`, `2026-12-24T09:00:00`,
    /// `2026-12-24T09:00:00[Europe/Berlin]`, `2026-12-24T09:00:00Z`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Date(d) => write!(f, "{d}"),
            Self::Floating(dt) => write!(f, "{}", dt.strftime(DOC_DT)),
            Self::Zoned { local, tzid } => write!(f, "{}[{tzid}]", local.strftime(DOC_DT)),
            Self::Utc(dt) => write!(f, "{}Z", dt.strftime(DOC_DT)),
        }
    }
}

fn parse_dt(s: &str) -> Result<civil::DateTime, TimeError> {
    civil::DateTime::strptime(DOC_DT, s).map_err(|_| TimeError::Invalid)
}

impl FromStr for TimeValue {
    type Err = TimeError;

    /// Parses the document form (see `Display`).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if !s.contains('T') {
            return civil::Date::strptime("%Y-%m-%d", s)
                .map(Self::Date)
                .map_err(|_| TimeError::Invalid);
        }
        if let Some(rest) = s.strip_suffix(']') {
            let (dt, tz) = rest.split_once('[').ok_or(TimeError::Invalid)?;
            if !valid_tzid(tz) {
                return Err(TimeError::InvalidTzid);
            }
            return Ok(Self::Zoned {
                local: parse_dt(dt)?,
                tzid: tz.to_owned(),
            });
        }
        if let Some(dt) = s.strip_suffix('Z') {
            return Ok(Self::Utc(parse_dt(dt)?));
        }
        Ok(Self::Floating(parse_dt(s)?))
    }
}
