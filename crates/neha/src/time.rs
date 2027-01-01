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

/// One local wall-clock reading of an instant in a named IANA time zone.
///
/// Confirmations quote these parts instead of converting the UTC instant and
/// deriving the weekday themselves, which is how a wrong weekday once reached
/// a User.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalDateTime {
    /// The local calendar date, `YYYY-MM-DD`.
    pub date: String,
    /// The local time of day, `HH:MM`.
    pub time: String,
    /// The full English weekday name, such as `Tuesday`.
    pub weekday: &'static str,
}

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

    /// Returns this instant's local date, time, and weekday in an IANA time
    /// zone, or `None` when the zone is not available.
    #[must_use]
    pub fn local_datetime(self, time_zone_name: &str) -> Option<LocalDateTime> {
        Some(self.local_datetime_in(time_zone(time_zone_name)?))
    }

    /// Returns this instant's local date, time, and weekday in one zone.
    fn local_datetime_in(self, zone: jiff::tz::TimeZone) -> LocalDateTime {
        let local = self.0.to_zoned_datetime(zone);
        LocalDateTime {
            date: local.strftime("%Y-%m-%d").to_string(),
            time: local.strftime("%H:%M").to_string(),
            weekday: weekday_name(local.weekday()),
        }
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

    /// Parses one history range bound: an RFC 3339 instant or a `YYYY-MM-DD`
    /// UTC date.
    ///
    /// A date names the whole UTC day, so a range that starts on it begins at
    /// its first microsecond and a range that ends on it closes at its last.
    #[must_use]
    pub fn parse_history_bound(text: &str, end: bool) -> Option<Self> {
        let text = text.trim();
        if let Ok(instant) = text.parse::<jiff::Timestamp>() {
            return Some(Self::truncate(instant));
        }
        let date = parse_calendar_date(text)?;
        let start = jiff::tz::TimeZone::UTC
            .to_timestamp(date.at(0, 0, 0, 0))
            .ok()
            .map(Self)?;
        if end {
            Self::from_microseconds(start.as_microseconds().checked_add(86_400_000_000 - 1)?)
        } else {
            Some(start)
        }
    }

    fn truncate(value: jiff::Timestamp) -> Self {
        jiff::Timestamp::from_microsecond(value.as_microsecond())
            .ok()
            .map_or(Self::UNIX_EPOCH, Self)
    }
}

/// Parses an exact `YYYY-MM-DD` UTC calendar date without accepting trailing
/// time or time-zone text.
fn parse_calendar_date(text: &str) -> Option<jiff::civil::Date> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if !bytes[..4]
        .iter()
        .chain(&bytes[5..7])
        .chain(&bytes[8..10])
        .all(u8::is_ascii_digit)
    {
        return None;
    }
    let year: i16 = text[..4].parse().ok()?;
    let month: i8 = text[5..7].parse().ok()?;
    let day: i8 = text[8..10].parse().ok()?;
    jiff::civil::Date::new(year, month, day).ok()
}

/// Returns the next local wall-clock occurrence strictly after `after`.
///
/// `weekday` uses Monday = 1 through Sunday = 7. `month_day` clamps to the
/// month's last day, so the 31st fires on the 30th or 28th/29th when needed.
/// Nonexistent spring-forward DST wall times are skipped rather than moved to
/// another instant, and repeated fall-back wall times fire once at their
/// earlier occurrence.
#[must_use]
pub fn next_local_time(
    after: Timestamp,
    zone: jiff::tz::TimeZone,
    weekday: Option<u8>,
    month_day: Option<u8>,
    hour: u8,
    minute: u8,
) -> Option<Timestamp> {
    next_local_time_on_day(after, zone, 200_000, hour, minute, |date| {
        if weekday.is_some_and(|wanted| wanted != date.weekday() as u8) {
            return false;
        }
        if let Some(day) = month_day {
            let last = (1..=31)
                .rev()
                .find(|candidate| {
                    jiff::civil::Date::new(date.year(), date.month(), *candidate).is_ok()
                })
                .unwrap_or(28);
            if i16::from(day).min(i16::from(last)) != i16::from(date.day()) {
                return false;
            }
        }
        true
    })
}

/// Returns the next local wall-clock occurrence strictly after `after` on a
/// local calendar day accepted by `matches_day`, searching at most `max_days`
/// calendar days ahead.
///
/// Nonexistent spring-forward DST wall times are skipped rather than moved to
/// another instant, and repeated fall-back wall times fire once at their
/// earlier occurrence.
#[must_use]
pub fn next_local_time_on_day(
    after: Timestamp,
    zone: jiff::tz::TimeZone,
    max_days: u32,
    hour: u8,
    minute: u8,
    mut matches_day: impl FnMut(jiff::civil::Date) -> bool,
) -> Option<Timestamp> {
    if hour >= 24 || minute >= 60 {
        return None;
    }
    let first = after.0.to_zoned_datetime(zone.clone()).date();
    for offset in 0..=max_days {
        let date = first
            .checked_add(jiff::Span::new().days(i32::try_from(offset).ok()?))
            .ok()?;
        if !matches_day(date) {
            continue;
        }
        let datetime = date.at(i8::try_from(hour).ok()?, i8::try_from(minute).ok()?, 0, 0);
        let ambiguous = zone.to_ambiguous_timestamp(datetime);
        if matches!(ambiguous.offset(), jiff::tz::AmbiguousOffset::Gap { .. }) {
            continue;
        }
        if let Ok(ts) = ambiguous.earlier()
            && ts > after.0
        {
            return Some(Timestamp(ts));
        }
    }
    None
}

/// Parses an IANA time zone name at the client boundary.
#[must_use]
pub fn time_zone(name: &str) -> Option<jiff::tz::TimeZone> {
    jiff::tz::TimeZone::get(name).ok()
}

/// Returns the full English name of one weekday.
fn weekday_name(weekday: jiff::civil::Weekday) -> &'static str {
    use jiff::civil::Weekday;

    match weekday {
        Weekday::Monday => "Monday",
        Weekday::Tuesday => "Tuesday",
        Weekday::Wednesday => "Wednesday",
        Weekday::Thursday => "Thursday",
        Weekday::Friday => "Friday",
        Weekday::Saturday => "Saturday",
        Weekday::Sunday => "Sunday",
    }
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
    fn local_datetime_reads_the_calendar_and_weekday_of_its_zone() {
        let instant: Timestamp = "2026-12-21T23:30:00Z".parse().unwrap();
        // The UTC date is Monday; the same instant in UTC+8 is already Tuesday.
        let utc = instant.local_datetime_in(jiff::tz::TimeZone::UTC);
        assert_eq!(utc.date, "2026-12-21");
        assert_eq!(utc.time, "23:30");
        assert_eq!(utc.weekday, "Monday");
        let shanghai = instant.local_datetime_in(jiff::tz::TimeZone::fixed(jiff::tz::offset(8)));
        assert_eq!(shanghai.date, "2026-12-22");
        assert_eq!(shanghai.time, "07:30");
        assert_eq!(shanghai.weekday, "Tuesday");
        // A non-integer offset zone lands on the same local day at 05:00.
        let kolkata = instant
            .local_datetime("Asia/Kolkata")
            .expect("half-hour zone");
        assert_eq!(kolkata.date, "2026-12-22");
        assert_eq!(kolkata.time, "05:00");
        assert_eq!(kolkata.weekday, "Tuesday");
        assert!(instant.local_datetime("Not/AZone").is_none());
    }

    #[test]
    fn malformed_text_is_rejected() {
        assert!("2025-11-25 23:18:24".parse::<Timestamp>().is_err());
        assert!(serde_json::from_str::<Timestamp>("\"not-a-time\"").is_err());
    }

    #[test]
    fn a_history_bound_accepts_an_instant_or_a_whole_utc_day() {
        let instant = Timestamp::parse_history_bound("2025-12-01T08:30:00+08:00", false).unwrap();
        assert_eq!(instant.to_string(), "2025-12-01T00:30:00Z");
        let day_start = Timestamp::parse_history_bound("2025-12-01", false).unwrap();
        assert_eq!(day_start.to_string(), "2025-12-01T00:00:00Z");
        let day_end = Timestamp::parse_history_bound(" 2025-12-01 ", true).unwrap();
        assert_eq!(day_end.to_string(), "2025-12-01T23:59:59.999999Z");
        assert_eq!(day_end.date(), "2025-12-01");
        assert!(Timestamp::parse_history_bound("yesterday", false).is_none());
        assert!(Timestamp::parse_history_bound("2025-13-01", false).is_none());
        // Naive timestamps without an offset must not silently collapse to a
        // whole UTC day.
        assert!(Timestamp::parse_history_bound("2025-12-01T14:00:00", false).is_none());
        assert!(Timestamp::parse_history_bound("2025-12-01 14:00:00", true).is_none());
        assert!(Timestamp::parse_history_bound("20251201", false).is_none());
        // Dates outside the timestamp range fail instead of falling back to
        // the Unix epoch.
        assert!(Timestamp::parse_history_bound("9999-12-31", false).is_none());
        assert!(Timestamp::parse_history_bound("9999-12-30", true).is_none());
    }

    #[test]
    fn next_local_time_skips_dst_spring_forward_gap() {
        // America/New_York DST rule (2nd Sunday of March 02:00 EST -> 03:00 EDT,
        // 1st Sunday of November 02:00 EDT -> 01:00 EST) without requiring tzdb.
        let zone = jiff::tz::TimeZone::posix("EST5EDT,M3.2.0,M11.1.0")
            .expect("America/New_York POSIX rule");
        // On 2026-03-08 clocks jump from 02:00 EST (-05:00) to 03:00 EDT (-04:00),
        // so 02:30 does not exist and is skipped to 2026-03-09 02:30 EDT (06:30Z).
        let after: Timestamp = "2026-03-08T06:00:00Z".parse().unwrap();
        let next = super::next_local_time(after, zone, None, None, 2, 30);
        assert_eq!(next, Some("2026-03-09T06:30:00Z".parse().unwrap()));
    }

    #[test]
    fn next_local_time_fires_once_at_earlier_dst_fall_back_fold() {
        let zone = jiff::tz::TimeZone::posix("EST5EDT,M3.2.0,M11.1.0")
            .expect("America/New_York POSIX rule");
        // On 2026-11-01 clocks repeat 01:00..02:00 (EDT -04:00 then EST -05:00).
        // 01:30 fires once at the earlier EDT instant (05:30Z), never twice.
        let before: Timestamp = "2026-11-01T05:00:00Z".parse().unwrap();
        let earlier_edt: Timestamp = "2026-11-01T05:30:00Z".parse().unwrap();
        let next_day_est: Timestamp = "2026-11-02T06:30:00Z".parse().unwrap();

        assert_eq!(
            super::next_local_time(before, zone.clone(), None, None, 1, 30),
            Some(earlier_edt)
        );
        // After the earlier EDT firing, the next occurrence advances to the
        // following day instead of double-firing at the second EST 01:30 (06:30Z).
        assert_eq!(
            super::next_local_time(earlier_edt, zone.clone(), None, None, 1, 30),
            Some(next_day_est)
        );
        // Even between the two 01:30 instants (01:00 EST = 06:00Z), the repeated
        // occurrence does not fire a second time on 2026-11-01.
        let between: Timestamp = "2026-11-01T06:00:00Z".parse().unwrap();
        assert_eq!(
            super::next_local_time(between, zone, None, None, 1, 30),
            Some(next_day_est)
        );
    }
}
