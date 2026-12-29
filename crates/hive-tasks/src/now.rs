//! The moment a task is looked at, and what follows from its dates then.

use hive_time::{TimeValue, TimeZones};
use jiff::civil::{self, Weekday};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

/// Now, where the person is. This crate has no clock and no zone rules: both come from here.
#[derive(Clone)]
pub struct Now<'a> {
    at: Timestamp,
    local: civil::DateTime,
    zone: TimeZone,
    zones: &'a dyn TimeZones,
    week_start: Weekday,
}

impl std::fmt::Debug for Now<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Now")
            .field("at", &self.at)
            .field("local", &self.local)
            .field("week_start", &self.week_start)
            .finish_non_exhaustive()
    }
}

impl<'a> Now<'a> {
    /// The moment `at` for a person in `zone`; `zones` knows the zones tasks name. Weeks start
    /// on Monday.
    #[must_use]
    pub fn new(at: Timestamp, zone: TimeZone, zones: &'a dyn TimeZones) -> Self {
        Self {
            at,
            local: zone.to_datetime(at),
            zone,
            zones,
            week_start: Weekday::Monday,
        }
    }

    /// Another first day of the week.
    #[must_use]
    pub fn weeks_from(mut self, day: Weekday) -> Self {
        self.week_start = day;
        self
    }

    /// The wall clock time of a value where the person is; midnight for a whole day. A zone
    /// nobody knows is read as the person's own rather than dropped.
    fn local(&self, value: &TimeValue) -> civil::DateTime {
        let from = match value {
            TimeValue::Date(day) => return day.to_datetime(civil::Time::midnight()),
            TimeValue::Floating(local) => return *local,
            TimeValue::Utc(_) => Some(TimeZone::UTC),
            TimeValue::Zoned { tzid, .. } => self.zones.get(tzid),
        };
        let (TimeValue::Utc(there) | TimeValue::Zoned { local: there, .. }) = value else {
            return self.local;
        };
        from.and_then(|zone| zone.to_timestamp(*there).ok())
            .map_or(*there, |at| self.zone.to_datetime(at))
    }

    /// Whether the moment has come; a whole day comes with its midnight.
    #[must_use]
    pub fn reached(&self, value: &TimeValue) -> bool {
        self.local(value) <= self.local
    }

    /// Whether the moment is over; a whole day is over with its last second.
    #[must_use]
    pub fn passed(&self, value: &TimeValue) -> bool {
        if value.is_date() {
            self.days_until(value) < 0
        } else {
            self.local(value) < self.local
        }
    }

    /// Calendar days from today to the day of the value; negative when it is over.
    #[must_use]
    pub fn days_until(&self, value: &TimeValue) -> i32 {
        days_between(self.local.date(), self.local(value).date())
    }

    /// Full days (of 24 hours) since then, 0 for a time ahead: a clock that was wrong makes no
    /// task younger than new.
    #[must_use]
    pub fn days_since(&self, then: Timestamp) -> i32 {
        let hours = self
            .at
            .duration_since(then)
            .max(SignedDuration::ZERO)
            .as_hours();
        i32::try_from(hours / 24).unwrap_or(i32::MAX)
    }

    /// Whether the day of the value is in the current week.
    #[must_use]
    pub fn in_this_week(&self, value: &TimeValue) -> bool {
        let gone = self.local.weekday().since(self.week_start);
        let left = 6 - gone;
        (-i32::from(gone)..=i32::from(left)).contains(&self.days_until(value))
    }
}

fn days_between(from: civil::Date, to: civil::Date) -> i32 {
    // Both days are in jiff's range, and so is the distance.
    i32::try_from(to.duration_since(from).as_hours() / 24).unwrap_or(0)
}
