//! Server-assigned timestamps.
//!
//! The Space assigns every record event a timestamp in UTC with microsecond
//! precision. It crosses the wire as an RFC 3339 string; clients render it in
//! their own time zone.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An instant in UTC at microsecond precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Timestamp(jiff::Timestamp);

impl Timestamp {
    /// The instant before the first event.
    pub const UNIX_EPOCH: Self = Self(jiff::Timestamp::UNIX_EPOCH);

    /// Returns the current instant, truncated to microseconds.
    #[must_use]
    pub fn now() -> Self {
        Self::truncate(jiff::Timestamp::now())
    }

    /// Builds an instant from microseconds since the Unix epoch.
    #[must_use]
    pub fn from_microseconds(value: i64) -> Option<Self> {
        jiff::Timestamp::from_microsecond(value).ok().map(Self)
    }

    /// Returns microseconds since the Unix epoch.
    #[must_use]
    pub fn as_microseconds(self) -> i64 {
        self.0.as_microsecond()
    }

    /// Returns the UTC date, `YYYY-MM-DD`.
    ///
    /// Memory entries show their date in the prompt so the Model can judge
    /// how old a fact is without another read.
    #[must_use]
    pub fn date(self) -> String {
        self.0
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .strftime("%Y-%m-%d")
            .to_string()
    }

    /// Returns the UTC calendar month key, `YYYY-MM`.
    #[must_use]
    pub fn utc_month_key(self) -> String {
        self.0
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .strftime("%Y-%m")
            .to_string()
    }

    /// Returns `00:00:00Z` on this instant's UTC calendar day.
    #[must_use]
    pub fn utc_day_start(self) -> Self {
        let date = self.0.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
        let dt = date.at(0, 0, 0, 0);
        jiff::tz::TimeZone::UTC
            .to_timestamp(dt)
            .map(Self)
            .unwrap_or(Self::UNIX_EPOCH)
    }

    /// Returns `00:00:00Z` on the first day of this instant's UTC calendar month.
    #[must_use]
    pub fn utc_month_start(self) -> Self {
        let date = self.0.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
        let first = jiff::civil::Date::new(date.year(), date.month(), 1).unwrap_or(date);
        let dt = first.at(0, 0, 0, 0);
        jiff::tz::TimeZone::UTC
            .to_timestamp(dt)
            .map(Self)
            .unwrap_or(Self::UNIX_EPOCH)
    }

    /// Returns `00:00:00Z` on the first day of the next UTC calendar month.
    #[must_use]
    pub fn utc_next_month_start(self) -> Self {
        let date = self.0.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
        let (year, month) = if date.month() == 12 {
            (date.year().saturating_add(1), 1)
        } else {
            (date.year(), date.month() + 1)
        };
        let next = jiff::civil::Date::new(year, month, 1).unwrap_or(date);
        let dt = next.at(0, 0, 0, 0);
        jiff::tz::TimeZone::UTC
            .to_timestamp(dt)
            .map(Self)
            .unwrap_or(Self::UNIX_EPOCH)
    }

    fn truncate(value: jiff::Timestamp) -> Self {
        jiff::Timestamp::from_microsecond(value.as_microsecond())
            .ok()
            .map_or(Self::UNIX_EPOCH, Self)
    }
}

/// Returns the next local wall-clock occurrence strictly after `after`.
///
/// `weekday` uses Monday = 1 through Sunday = 7. `month_day` clamps to the
/// month's last day, so the 31st fires on the 30th or 28th/29th when needed.
/// Nonexistent DST wall times are skipped rather than moved to another instant.
#[must_use]
pub fn next_local_time(
    after: Timestamp,
    zone: jiff::tz::TimeZone,
    weekday: Option<u8>,
    month_day: Option<u8>,
    hour: u8,
    minute: u8,
) -> Option<Timestamp> {
    let first = after.0.to_zoned_datetime(zone.clone()).date();
    for offset in 0..200_000_i32 {
        let date = first.checked_add(jiff::Span::new().days(offset)).ok()?;
        if weekday.is_some_and(|wanted| wanted != date.weekday() as u8) {
            continue;
        }
        if let Some(day) = month_day {
            let last = (1..=31)
                .rev()
                .find(|candidate| {
                    jiff::civil::Date::new(date.year(), date.month(), *candidate).is_ok()
                })
                .unwrap_or(28);
            if i16::from(day).min(i16::from(last)) != i16::from(date.day()) {
                continue;
            }
        }
        let datetime = date.at(i8::try_from(hour).ok()?, i8::try_from(minute).ok()?, 0, 0);
        if let Ok(zoned) = zone.to_ambiguous_zoned_datetime(datetime).unambiguous()
            && zoned.timestamp() > after.0
        {
            return Some(Timestamp(zoned.timestamp()));
        }
    }
    None
}

/// Parses an IANA time zone name at the client boundary.
#[must_use]
pub fn time_zone(name: &str) -> Option<jiff::tz::TimeZone> {
    jiff::tz::TimeZone::get(name).ok()
}

impl fmt::Display for Timestamp {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for Timestamp {
    type Err = jiff::Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse::<jiff::Timestamp>().map(Self::truncate)
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;

        text.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::Timestamp;

    const GOLDEN: &str = "2025-11-25T23:18:24.123456Z";
    const GOLDEN_MICROSECONDS: i64 = 1_764_112_704_123_456;

    #[test]
    fn crosses_the_wire_as_rfc_3339_utc() {
        let timestamp = Timestamp::from_microseconds(GOLDEN_MICROSECONDS).unwrap();

        assert_eq!(timestamp.to_string(), GOLDEN);
        assert_eq!(
            serde_json::to_string(&timestamp).unwrap(),
            format!("\"{GOLDEN}\"")
        );
        assert_eq!(
            serde_json::from_str::<Timestamp>(&format!("\"{GOLDEN}\""))
                .unwrap()
                .as_microseconds(),
            GOLDEN_MICROSECONDS
        );
    }

    #[test]
    fn finer_precision_is_truncated_to_microseconds() {
        let parsed: Timestamp = "2025-11-25T23:18:24.123456789Z"
            .parse()
            .expect("a nanosecond timestamp parses");

        assert_eq!(parsed.as_microseconds(), GOLDEN_MICROSECONDS);
        assert_eq!(parsed.to_string(), GOLDEN);
        assert_eq!(
            serde_json::to_string(&parsed).unwrap(),
            format!("\"{GOLDEN}\"")
        );
    }

    #[test]
    fn keeps_microsecond_precision() {
        let timestamp = Timestamp::from_microseconds(1).unwrap();

        assert_eq!(timestamp.as_microseconds(), 1);
        assert_eq!(timestamp.to_string(), "1970-01-01T00:00:00.000001Z");
        assert_eq!(timestamp.date(), "1970-01-01");
    }

    #[test]
    fn now_is_an_instant_after_the_epoch() {
        assert!(Timestamp::now().as_microseconds() > 0);
    }

    #[test]
    fn the_date_is_the_utc_calendar_day() {
        let last_microsecond = Timestamp::from_microseconds(1_767_225_599_999_999).unwrap();
        let midnight = Timestamp::from_microseconds(1_767_225_600_000_000).unwrap();

        assert_eq!(last_microsecond.date(), "2025-12-31");
        assert_eq!(midnight.date(), "2026-01-01");
    }

    #[test]
    fn malformed_text_is_rejected() {
        assert!("2025-11-25 23:18:24".parse::<Timestamp>().is_err());
        assert!(serde_json::from_str::<Timestamp>("\"not-a-time\"").is_err());
    }
}
