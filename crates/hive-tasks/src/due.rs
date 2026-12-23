//! Due date: a date, or a date and time with time zone as in iCalendar.

use std::fmt;
use std::str::FromStr;

use jiff::civil;

/// When a task is due. Stored in the document as one text field so that the whole date
/// resolves (and conflicts) as one value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Due {
    /// A whole day (`DUE;VALUE=DATE`).
    Date(civil::Date),
    /// Local time without zone ("floating" in iCalendar).
    Floating(civil::DateTime),
    /// Local time in a named zone (`DUE;TZID=Europe/Berlin`). The zone is kept by name and not
    /// resolved here (no time zone database, no I/O).
    Zoned {
        /// Wall clock time in that zone.
        local: civil::DateTime,
        /// IANA name, e.g. `Europe/Berlin`.
        tzid: String,
    },
    /// UTC (`…Z`).
    Utc(civil::DateTime),
}

/// Text that is not a valid due date.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid due date")]
pub struct DueError;

fn valid_tzid(s: &str) -> bool {
    !s.is_empty()
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c, '[' | ']' | '"' | ';' | ':'))
}

impl fmt::Display for Due {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Date(d) => write!(f, "{d}"),
            Self::Floating(dt) => write!(f, "{}", dt.strftime("%Y-%m-%dT%H:%M:%S")),
            Self::Zoned { local, tzid } => {
                write!(f, "{}[{tzid}]", local.strftime("%Y-%m-%dT%H:%M:%S"))
            }
            Self::Utc(dt) => write!(f, "{}Z", dt.strftime("%Y-%m-%dT%H:%M:%S")),
        }
    }
}

fn parse_dt(s: &str) -> Result<civil::DateTime, DueError> {
    civil::DateTime::strptime("%Y-%m-%dT%H:%M:%S", s).map_err(|_| DueError)
}

impl FromStr for Due {
    type Err = DueError;

    /// Parses the document form: `2026-12-24`, `2026-12-24T09:00:00`,
    /// `2026-12-24T09:00:00[Europe/Berlin]`, `2026-12-24T09:00:00Z`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if !s.contains('T') {
            return civil::Date::strptime("%Y-%m-%d", s)
                .map(Self::Date)
                .map_err(|_| DueError);
        }
        if let Some(rest) = s.strip_suffix(']') {
            let (dt, tz) = rest.split_once('[').ok_or(DueError)?;
            if !valid_tzid(tz) {
                return Err(DueError);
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

impl Due {
    /// iCalendar value and parameters of `DUE`: `(value, VALUE=DATE?, TZID?)`.
    pub(crate) fn to_ical(&self) -> (String, bool, Option<&str>) {
        match self {
            Self::Date(d) => (d.strftime("%Y%m%d").to_string(), true, None),
            Self::Floating(dt) => (dt.strftime("%Y%m%dT%H%M%S").to_string(), false, None),
            Self::Zoned { local, tzid } => (
                local.strftime("%Y%m%dT%H%M%S").to_string(),
                false,
                Some(tzid.as_str()),
            ),
            Self::Utc(dt) => (dt.strftime("%Y%m%dT%H%M%SZ").to_string(), false, None),
        }
    }

    /// From an iCalendar `DUE` value with its parameters.
    pub(crate) fn from_ical(
        value: &str,
        is_date: bool,
        tzid: Option<&str>,
    ) -> Result<Self, DueError> {
        if is_date || value.len() == 8 {
            return civil::Date::strptime("%Y%m%d", value)
                .map(Self::Date)
                .map_err(|_| DueError);
        }
        if let Some(v) = value.strip_suffix('Z') {
            return civil::DateTime::strptime("%Y%m%dT%H%M%S", v)
                .map(Self::Utc)
                .map_err(|_| DueError);
        }
        let local = civil::DateTime::strptime("%Y%m%dT%H%M%S", value).map_err(|_| DueError)?;
        match tzid {
            Some(tz) if valid_tzid(tz) => Ok(Self::Zoned {
                local,
                tzid: tz.to_owned(),
            }),
            Some(_) => Err(DueError),
            None => Ok(Self::Floating(local)),
        }
    }
}
