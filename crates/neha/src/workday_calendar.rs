//! Offline Chinese statutory workday calendars.
//!
//! Standing Work `workdays` schedules need the State Council's official
//! holiday days and adjusted working weekend days without network access or a
//! lunar calendar. The built-in `CN` table covers 2025 through 2027 and is
//! compiled in so every Space, `WakeupState`, and event replay derives the
//! same due instants:
//!
//! - 2025: 国务院办公厅 国办发明电〔2024〕7号
//! - 2026: 国务院办公厅 国办发明电〔2025〕7号
//! - 2027: 国务院办公厅 国办发明电〔2026〕10号
//!
//! A deployment may supply future years (strictly after 2027) through a JSON
//! file named by [`WORKDAY_CALENDARS_ENV`]. Built-in years are never
//! overridable, so a record written by an older deployment replays identically
//! after the override changes. Years the tables do not cover fall back to
//! Monday through Friday and report `calendar_known = false`, so callers can
//! tell a user the calendar is not updated yet.
//!
//! The override file is a JSON object from calendar name to year to that
//! year's holidays and adjusted workdays:
//!
//! ```json
//! {
//!   "CN": {
//!     "2028": {
//!       "holidays": ["2028-01-01", "2028-01-02"],
//!       "workdays": ["2028-01-26"]
//!     }
//!   }
//! }
//! ```
//!
//! Unknown calendars, malformed dates, dates outside their named year, years
//! that are already built in, duplicate days, and days named as both a holiday
//! and a workday are rejected with an error naming the problem. An override
//! year may not declare more than [`MAX_CONSECUTIVE_NON_WORKDAYS`] consecutive
//! non-workdays, counting runs across year boundaries, so a valid table always
//! has a workday within the schedule lookahead bound.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

use serde::Deserialize;

/// The environment variable naming an optional JSON calendar override file.
pub const WORKDAY_CALENDARS_ENV: &str = "NEHA_WORKDAY_CALENDARS";

/// The workday calendar version 1 supports.
pub const CN_CALENDAR: &str = "CN";

/// The first year in the built-in table.
pub const BUILTIN_FIRST_YEAR: u16 = 2025;

/// The last year in the built-in table.
pub const BUILTIN_LAST_YEAR: u16 = 2027;

/// The most consecutive non-workdays an override year may contain.
///
/// A workday schedule searches at most `WORKDAY_LOOKAHEAD_DAYS` (32) calendar
/// days for its next due date. Capping any consecutive non-workday run at 28
/// leaves headroom for a holiday run that also crosses a year boundary or a
/// DST edge, while rejecting an override that could make `next_due` absent.
pub const MAX_CONSECUTIVE_NON_WORKDAYS: u32 = 28;

/// Inclusive built-in holiday spans `(year, start_month, start_day, end_month, end_day)`.
///
/// Each span is the official statutory holiday period, including the weekends
/// inside it; [`CN_MAKEUP_WORKDAYS`] restores the adjusted weekend workdays.
const CN_HOLIDAYS: &[(u16, u8, u8, u8, u8)] = &[
    // 2025 (国办发明电〔2024〕7号)
    (2025, 1, 1, 1, 1),
    (2025, 1, 28, 2, 4),
    (2025, 4, 4, 4, 6),
    (2025, 5, 1, 5, 5),
    (2025, 5, 31, 6, 2),
    (2025, 10, 1, 10, 8),
    // 2026 (国办发明电〔2025〕7号)
    (2026, 1, 1, 1, 3),
    (2026, 2, 15, 2, 23),
    (2026, 4, 4, 4, 6),
    (2026, 5, 1, 5, 5),
    (2026, 6, 19, 6, 21),
    (2026, 9, 25, 9, 27),
    (2026, 10, 1, 10, 7),
    // 2027 (国办发明电〔2026〕10号)
    (2027, 1, 1, 1, 3),
    (2027, 2, 5, 2, 13),
    (2027, 4, 3, 4, 5),
    (2027, 5, 1, 5, 5),
    (2027, 6, 9, 6, 9),
    (2027, 9, 15, 9, 15),
    (2027, 10, 1, 10, 7),
];

/// Sorted adjusted working days `(year, month, day)` that fall on a weekend.
const CN_MAKEUP_WORKDAYS: &[(u16, u8, u8)] = &[
    // 2025: 1/26, 2/8, 4/27, 9/28, 10/11
    (2025, 1, 26),
    (2025, 2, 8),
    (2025, 4, 27),
    (2025, 9, 28),
    (2025, 10, 11),
    // 2026: 1/4, 2/14, 2/28, 5/9, 9/20, 10/10
    (2026, 1, 4),
    (2026, 2, 14),
    (2026, 2, 28),
    (2026, 5, 9),
    (2026, 9, 20),
    (2026, 10, 10),
    // 2027: 1/31, 2/14, 5/8, 9/26, 10/9
    (2027, 1, 31),
    (2027, 2, 14),
    (2027, 5, 8),
    (2027, 9, 26),
    (2027, 10, 9),
];

/// Local or deployment calendar overrides for years after the built-in table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CalendarOverrides {
    years: BTreeMap<u16, YearCalendar>,
}

/// One override year's sorted special days.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct YearCalendar {
    holidays: Vec<(u8, u8)>,
    workdays: Vec<(u8, u8)>,
}

/// One override year as written in the JSON file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideYear {
    #[serde(default)]
    holidays: Vec<String>,
    #[serde(default)]
    workdays: Vec<String>,
}

impl CalendarOverrides {
    /// Parses and strictly validates one override JSON document.
    pub fn parse(text: &str) -> Result<Self, String> {
        let raw: BTreeMap<String, BTreeMap<String, OverrideYear>> = serde_json::from_str(text)
            .map_err(|error| format!("invalid workday calendar override JSON: {error}"))?;
        let mut overrides = Self::default();
        for (calendar, years) in raw {
            if calendar != CN_CALENDAR {
                return Err(format!(
                    "workday calendar override names unsupported calendar {calendar:?}; version 1 supports only {CN_CALENDAR:?}"
                ));
            }
            for (year_text, year_entry) in years {
                let year = parse_year_key(&year_text)?;
                if year < BUILTIN_FIRST_YEAR {
                    return Err(format!(
                        "workday calendar override year {year} is before the built-in calendar ({BUILTIN_FIRST_YEAR}..={BUILTIN_LAST_YEAR})"
                    ));
                }
                if year <= BUILTIN_LAST_YEAR {
                    return Err(format!(
                        "workday calendar override year {year} is a built-in year ({BUILTIN_FIRST_YEAR}..={BUILTIN_LAST_YEAR}) and cannot be overridden"
                    ));
                }
                let holidays = parse_days(year, &year_entry.holidays, "holidays")?;
                let workdays = parse_days(year, &year_entry.workdays, "workdays")?;
                if holidays.is_empty() && workdays.is_empty() {
                    return Err(format!(
                        "workday calendar override for {CN_CALENDAR} year {year} names no holidays or workdays"
                    ));
                }
                if let Some(&(month, day)) = workdays
                    .iter()
                    .find(|day| holidays.binary_search(day).is_ok())
                {
                    return Err(format!(
                        "workday calendar override for {CN_CALENDAR} {year}-{month:02}-{day:02} is both a holiday and a workday"
                    ));
                }
                overrides
                    .years
                    .insert(year, YearCalendar { holidays, workdays });
            }
        }
        overrides.validate_non_workday_runs()?;
        Ok(overrides)
    }

    /// Rejects an override that leaves more than
    /// [`MAX_CONSECUTIVE_NON_WORKDAYS`] consecutive non-workdays.
    ///
    /// The run is evaluated with the calendar rule that actually applies on
    /// each date: an override year uses its override, a built-in year uses the
    /// compiled table, and any other year uses the Monday-to-Friday fallback.
    /// Windows extend past both ends of each override year so a holiday run
    /// spanning New Year is checked as one run.
    fn validate_non_workday_runs(&self) -> Result<(), String> {
        for &year in self.years.keys() {
            let (Some(start), Some(end)) =
                (valid_civil_date(year, 1, 1), valid_civil_date(year, 12, 31))
            else {
                continue;
            };
            let mut run = 0u32;
            let mut date = start;
            let mut previous = start;
            for _ in 0..MAX_CONSECUTIVE_NON_WORKDAYS {
                let Ok(before) = previous.yesterday() else {
                    break;
                };
                if self.is_workday_date(before) {
                    break;
                }
                run += 1;
                previous = before;
            }
            loop {
                if self.is_workday_date(date) {
                    run = 0;
                } else {
                    run += 1;
                    if run > MAX_CONSECUTIVE_NON_WORKDAYS {
                        return Err(format!(
                            "workday calendar override for {CN_CALENDAR} year {year} has more than {MAX_CONSECUTIVE_NON_WORKDAYS} consecutive non-workdays ending {date}"
                        ));
                    }
                }
                if date == end {
                    break;
                }
                let Ok(next) = date.tomorrow() else {
                    break;
                };
                date = next;
            }
            for _ in 0..MAX_CONSECUTIVE_NON_WORKDAYS {
                let Ok(next) = date.tomorrow() else {
                    break;
                };
                date = next;
                if self.is_workday_date(date) {
                    break;
                }
                run += 1;
                if run > MAX_CONSECUTIVE_NON_WORKDAYS {
                    return Err(format!(
                        "workday calendar override for {CN_CALENDAR} year {year} has more than {MAX_CONSECUTIVE_NON_WORKDAYS} consecutive non-workdays ending {date}"
                    ));
                }
            }
        }
        Ok(())
    }

    /// Reads one date's workday status under this override set and the active
    /// neighboring calendar rules.
    fn is_workday_date(&self, date: jiff::civil::Date) -> bool {
        let (Ok(year), Ok(month), Ok(day)) = (
            u16::try_from(date.year()),
            u8::try_from(date.month()),
            u8::try_from(date.day()),
        ) else {
            return true;
        };
        is_workday_in(self, CN_CALENDAR, year, month, day).0
    }

    /// Reads and strictly validates one override JSON file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|error| {
            format!(
                "cannot read workday calendar override file {}: {error}",
                path.display()
            )
        })?;
        Self::parse(&text).map_err(|error| format!("{}: {error}", path.display()))
    }

    /// Returns `(is_workday, calendar_known)` for one calendar date.
    ///
    /// Built-in years always answer from the compiled table, even if an
    /// override names them. A future year covered by an override answers from
    /// it with `calendar_known = true`; an uncovered year or unknown calendar
    /// falls back to Monday through Friday with `calendar_known = false`.
    #[must_use]
    pub fn is_workday(&self, calendar: &str, year: u16, month: u8, day: u8) -> (bool, bool) {
        is_workday_in(self, calendar, year, month, day)
    }
}

/// Returns `(is_workday, calendar_known)` for one calendar date, using the
/// built-in table and any configured [`WORKDAY_CALENDARS_ENV`] override.
///
/// A calendar name other than `CN`, a year outside the built-in table without
/// an override, or an invalid calendar date falls back to Monday through
/// Friday with `calendar_known = false`.
#[must_use]
pub fn is_workday(calendar: &str, year: u16, month: u8, day: u8) -> (bool, bool) {
    match loaded_overrides() {
        Ok(overrides) => is_workday_in(overrides, calendar, year, month, day),
        Err(_) => is_workday_in(&CalendarOverrides::default(), calendar, year, month, day),
    }
}

/// Returns the error that kept the configured [`WORKDAY_CALENDARS_ENV`] file
/// from loading, when it is unreadable or fails validation.
///
/// An invalid override never changes the built-in table: scheduling falls back
/// to the built-in years and the Monday-to-Friday fallback beyond them. A
/// caller with a configuration-health surface can report this error to its
/// operator.
#[must_use]
pub fn override_load_error() -> Option<&'static str> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(error) = TEST_OVERRIDE_ERROR.with(std::cell::Cell::get) {
        return Some(error);
    }
    loaded_overrides().as_ref().err().map(String::as_str)
}

#[cfg(any(test, feature = "test-support"))]
std::thread_local! {
    /// A load failure installed for one test thread instead of the environment.
    static TEST_OVERRIDE_ERROR: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// Installs a workday override load failure for the current thread in tests.
///
/// `None` restores the process environment's result. The fallback calendar is
/// unchanged (built-in years plus Monday-to-Friday beyond them).
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn set_test_override_load_error(error: Option<&'static str>) {
    TEST_OVERRIDE_ERROR.with(|slot| slot.set(error));
}

fn loaded_overrides() -> &'static Result<CalendarOverrides, String> {
    static OVERRIDES: OnceLock<Result<CalendarOverrides, String>> = OnceLock::new();
    OVERRIDES.get_or_init(load_configured_overrides)
}

fn load_configured_overrides() -> Result<CalendarOverrides, String> {
    let Some(path) = std::env::var_os(WORKDAY_CALENDARS_ENV) else {
        return Ok(CalendarOverrides::default());
    };
    if path.is_empty() {
        return Ok(CalendarOverrides::default());
    }
    CalendarOverrides::load(Path::new(&path))
}

fn is_workday_in(
    overrides: &CalendarOverrides,
    calendar: &str,
    year: u16,
    month: u8,
    day: u8,
) -> (bool, bool) {
    let Some(weekday) = valid_civil_date(year, month, day).map(|date| date.weekday() as u8 <= 5)
    else {
        return (false, false);
    };
    if calendar != CN_CALENDAR {
        return (weekday, false);
    }
    if (BUILTIN_FIRST_YEAR..=BUILTIN_LAST_YEAR).contains(&year) {
        if CN_MAKEUP_WORKDAYS
            .binary_search(&(year, month, day))
            .is_ok()
        {
            return (true, true);
        }
        let holiday =
            CN_HOLIDAYS
                .iter()
                .any(|&(span_year, start_month, start_day, end_month, end_day)| {
                    span_year == year
                        && (month, day) >= (start_month, start_day)
                        && (month, day) <= (end_month, end_day)
                });
        return (!holiday && weekday, true);
    }
    if let Some(schedule) = overrides.years.get(&year) {
        if schedule.workdays.binary_search(&(month, day)).is_ok() {
            return (true, true);
        }
        if schedule.holidays.binary_search(&(month, day)).is_ok() {
            return (false, true);
        }
        return (weekday, true);
    }
    (weekday, false)
}

fn parse_year_key(text: &str) -> Result<u16, String> {
    if text.len() != 4 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!(
            "workday calendar override year {text:?} must be a four-digit year"
        ));
    }
    let year: u16 = text
        .parse()
        .map_err(|_| format!("workday calendar override year {text:?} is not a year"))?;
    Ok(year)
}

fn parse_days(year: u16, raw: &[String], field: &str) -> Result<Vec<(u8, u8)>, String> {
    let mut days = BTreeSet::new();
    for text in raw {
        let (month, day) = parse_date(year, text)?;
        if !days.insert((month, day)) {
            return Err(format!(
                "workday calendar override for {CN_CALENDAR} {year}-{month:02}-{day:02} repeats its {field} date"
            ));
        }
    }
    Ok(days.into_iter().collect())
}

fn parse_date(year: u16, text: &str) -> Result<(u8, u8), String> {
    let bytes = text.as_bytes();
    let shaped = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit);
    if !shaped {
        return Err(format!(
            "workday calendar override date {text:?} must be YYYY-MM-DD"
        ));
    }
    let date_year: u16 = text[..4]
        .parse()
        .map_err(|_| format!("workday calendar override date {text:?} has an invalid year"))?;
    let month: u8 = text[5..7]
        .parse()
        .map_err(|_| format!("workday calendar override date {text:?} has an invalid month"))?;
    let day: u8 = text[8..10]
        .parse()
        .map_err(|_| format!("workday calendar override date {text:?} has an invalid day"))?;
    if date_year != year {
        return Err(format!(
            "workday calendar override date {text:?} is not in year {year}"
        ));
    }
    if valid_civil_date(date_year, month, day).is_none() {
        return Err(format!(
            "workday calendar override date {text:?} is not a calendar date"
        ));
    }
    Ok((month, day))
}

fn valid_civil_date(year: u16, month: u8, day: u8) -> Option<jiff::civil::Date> {
    let year = i16::try_from(year).ok()?;
    let month = i8::try_from(month).ok()?;
    let day = i8::try_from(day).ok()?;
    jiff::civil::Date::new(year, month, day).ok()
}

#[cfg(test)]
mod tests {
    use super::{
        BUILTIN_LAST_YEAR, CN_CALENDAR, CN_HOLIDAYS, CN_MAKEUP_WORKDAYS, CalendarOverrides,
        is_workday, valid_civil_date,
    };

    /// Builds an override JSON document whose `holidays` are `count`
    /// consecutive calendar days starting at `year-start_month-start_day`.
    fn override_with_holiday_range(
        year: u16,
        start_month: u8,
        start_day: u8,
        count: u32,
    ) -> String {
        let mut years = std::collections::BTreeMap::<i16, Vec<String>>::new();
        let mut date = valid_civil_date(year, start_month, start_day).expect("a real start date");
        for _ in 0..count {
            years
                .entry(date.year())
                .or_default()
                .push(format!("\"{}\"", date.strftime("%Y-%m-%d")));
            date = date.tomorrow().expect("the test range stays in range");
        }
        let years = years
            .into_iter()
            .map(|(year, days)| format!(r#""{year}": {{"holidays": [{}]}}"#, days.join(",")))
            .collect::<Vec<_>>()
            .join(",");
        format!(r#"{{"CN": {{{years}}}}}"#)
    }

    fn assert_day(year: u16, month: u8, day: u8, expected: bool) {
        let date = valid_civil_date(year, month, day).expect("a real test date");
        assert_eq!(
            is_workday(CN_CALENDAR, year, month, day),
            (expected, true),
            "{date} weekday {:?}",
            date.weekday()
        );
    }

    #[test]
    fn the_builtin_tables_are_sorted_and_self_consistent() {
        assert!(
            CN_MAKEUP_WORKDAYS.windows(2).all(|pair| pair[0] < pair[1]),
            "makeup workdays are sorted without duplicates"
        );
        assert!(
            CN_HOLIDAYS.windows(2).all(|pair| {
                (pair[0].0, pair[0].1, pair[0].2, pair[0].3, pair[0].4)
                    <= (pair[1].0, pair[1].1, pair[1].2, pair[1].3, pair[1].4)
            }),
            "holiday spans are sorted without duplicates"
        );
        for &(year, month, day) in CN_MAKEUP_WORKDAYS {
            let date = valid_civil_date(year, month, day).expect("a real makeup workday");
            assert!(
                date.weekday() as u8 > 5,
                "{date} is an adjusted weekend workday"
            );
            assert!(
                !CN_HOLIDAYS.iter().any(|&(span_year, sm, sd, em, ed)| {
                    span_year == year && (month, day) >= (sm, sd) && (month, day) <= (em, ed)
                }),
                "{date} is not also a holiday"
            );
        }
        for year in 2025..=BUILTIN_LAST_YEAR {
            assert!(
                CN_HOLIDAYS.iter().any(|span| span.0 == year),
                "year {year} has built-in holidays"
            );
            assert!(
                CN_MAKEUP_WORKDAYS.iter().any(|day| day.0 == year),
                "year {year} has built-in adjusted workdays"
            );
        }
    }

    #[test]
    fn spring_festival_holidays_and_adjusted_workdays_match_the_state_council_tables() {
        // 2025: Jan 28 to Feb 4; Jan 26 (Sun) and Feb 8 (Sat) work.
        assert_day(2025, 1, 26, true);
        assert_day(2025, 1, 27, true);
        assert_day(2025, 1, 28, false);
        assert_day(2025, 2, 4, false);
        assert_day(2025, 2, 5, true);
        assert_day(2025, 2, 8, true);

        // 2026: Feb 15 to Feb 23; Feb 14 (Sat) and Feb 28 (Sat) work.
        assert_day(2026, 2, 13, true);
        assert_day(2026, 2, 14, true);
        assert_day(2026, 2, 15, false);
        assert_day(2026, 2, 23, false);
        assert_day(2026, 2, 24, true);
        assert_day(2026, 2, 28, true);

        // 2027: Feb 5 to Feb 13; Jan 31 (Sun) and Feb 14 (Sun) work.
        assert_day(2027, 1, 30, false);
        assert_day(2027, 1, 31, true);
        assert_day(2027, 2, 1, true);
        assert_day(2027, 2, 5, false);
        assert_day(2027, 2, 13, false);
        assert_day(2027, 2, 14, true);
        assert_day(2027, 2, 15, true);
    }

    #[test]
    fn national_day_duanwu_and_other_adjusted_workdays_match_the_tables() {
        // National Day / Mid-Autumn: 2025 Oct 1-8 with Sep 28 and Oct 11 work.
        assert_day(2025, 9, 28, true);
        assert_day(2025, 10, 1, false);
        assert_day(2025, 10, 8, false);
        assert_day(2025, 10, 9, true);
        assert_day(2025, 10, 11, true);
        // National Day: 2026 Oct 1-7 with Sep 20 and Oct 10 work.
        assert_day(2026, 9, 20, true);
        assert_day(2026, 10, 1, false);
        assert_day(2026, 10, 7, false);
        assert_day(2026, 10, 8, true);
        assert_day(2026, 10, 10, true);
        // National Day: 2027 Oct 1-7 with Sep 26 and Oct 9 work.
        assert_day(2027, 9, 26, true);
        assert_day(2027, 10, 1, false);
        assert_day(2027, 10, 7, false);
        assert_day(2027, 10, 8, true);
        assert_day(2027, 10, 9, true);

        // Duanwu: 2025 May 31 to Jun 2, 2026 Jun 19-21, 2027 Jun 9.
        assert_day(2025, 5, 31, false);
        assert_day(2025, 6, 2, false);
        assert_day(2025, 6, 3, true);
        assert_day(2026, 6, 19, false);
        assert_day(2026, 6, 21, false);
        assert_day(2026, 6, 22, true);
        assert_day(2027, 6, 9, false);
        assert_day(2027, 6, 10, true);

        // The remaining 2025 and 2026 adjusted weekend workdays.
        assert_day(2025, 4, 27, true);
        assert_day(2026, 1, 4, true);
        assert_day(2026, 5, 9, true);
        assert_day(2027, 5, 8, true);
        assert_day(2027, 4, 5, false);
        assert_day(2027, 4, 6, true);
        assert_day(2027, 4, 3, false);

        // An ordinary weekend and weekday.
        assert_day(2025, 1, 4, false);
        assert_day(2025, 1, 6, true);
        assert_day(2026, 3, 14, false);
        assert_day(2026, 3, 16, true);
    }

    #[test]
    fn cross_year_boundaries_follow_the_new_years_table() {
        // 2025-12-31 (Wed) is a workday; 2026-01-01..03 are New Year holidays;
        // 2026-01-04 (Sun) is adjusted work; 2026-01-05 is Monday.
        assert_day(2025, 12, 31, true);
        assert_day(2026, 1, 1, false);
        assert_day(2026, 1, 2, false);
        assert_day(2026, 1, 3, false);
        assert_day(2026, 1, 4, true);
        assert_day(2026, 1, 5, true);
        // 2026-12-31 (Thu) is a workday; 2027-01-01..03 are holidays.
        assert_day(2026, 12, 31, true);
        assert_day(2027, 1, 1, false);
        assert_day(2027, 1, 3, false);
        assert_day(2027, 1, 4, true);
        // 2027-12-31 (Fri) is a workday; 2028 is beyond the built-in table.
        assert_day(2027, 12, 31, true);
        assert_eq!(is_workday(CN_CALENDAR, 2028, 1, 1), (false, false));
        assert_eq!(is_workday(CN_CALENDAR, 2028, 1, 3), (true, false));
    }

    #[test]
    fn years_beyond_the_table_and_unknown_calendars_fall_back_to_weekdays() {
        // 2028-01-01 is Saturday, 2028-01-03 is Monday.
        assert_eq!(is_workday(CN_CALENDAR, 2028, 1, 1), (false, false));
        assert_eq!(is_workday(CN_CALENDAR, 2028, 1, 3), (true, false));
        // 2024-05-01 is a Wednesday, not in the built-in table.
        assert_eq!(is_workday(CN_CALENDAR, 2024, 5, 1), (true, false));
        // An unsupported calendar names no known statutory table.
        assert_eq!(is_workday("US", 2025, 1, 1), (true, false));
        assert_eq!(is_workday("US", 2025, 1, 4), (false, false));
        // Invalid dates are never workdays.
        assert_eq!(is_workday(CN_CALENDAR, 2025, 2, 30), (false, false));
        assert_eq!(is_workday(CN_CALENDAR, 2025, 13, 1), (false, false));
    }

    #[test]
    fn an_override_covers_future_years_without_touching_builtin_years() {
        let overrides = CalendarOverrides::parse(
            r#"{
                "CN": {
                    "2028": {
                        "holidays": ["2028-01-01", "2028-01-03"],
                        "workdays": ["2028-01-08"]
                    },
                    "2029": {
                        "holidays": ["2029-02-12"],
                        "workdays": ["2029-02-04"]
                    }
                }
            }"#,
        )
        .expect("a valid future-year override");
        // 2028-01-01 is Saturday, 2028-01-03 is Monday (listed holiday).
        assert_eq!(overrides.is_workday("CN", 2028, 1, 1), (false, true));
        assert_eq!(overrides.is_workday("CN", 2028, 1, 3), (false, true));
        assert_eq!(overrides.is_workday("CN", 2028, 1, 4), (true, true));
        // 2028-01-08 is Saturday (listed adjusted workday).
        assert_eq!(overrides.is_workday("CN", 2028, 1, 8), (true, true));
        assert_eq!(overrides.is_workday("CN", 2028, 1, 9), (false, true));
        assert_eq!(overrides.is_workday("CN", 2029, 2, 4), (true, true));
        assert_eq!(overrides.is_workday("CN", 2029, 2, 12), (false, true));
        // A year with no override stays unknown and falls back to Mon-Fri.
        assert_eq!(overrides.is_workday("CN", 2030, 1, 1), (true, false));
        // Built-in years always answer from the compiled table.
        assert_eq!(overrides.is_workday("CN", 2026, 2, 15), (false, true));
        assert_eq!(overrides.is_workday("CN", 2026, 2, 14), (true, true));
        // Other calendars stay unknown.
        assert_eq!(overrides.is_workday("US", 2028, 1, 3), (true, false));
    }

    #[test]
    fn an_override_cannot_replace_a_builtin_year() {
        for year in ["2024", "2025", "2026", "2027"] {
            let json = format!(r#"{{"CN": {{"{year}": {{"holidays": ["{year}-02-15"]}}}}}}"#);
            let error = CalendarOverrides::parse(&json).unwrap_err();
            assert!(
                error.contains(year) && error.contains("built-in"),
                "{year} override must be refused: {error}"
            );
        }
    }

    #[test]
    fn an_override_rejects_unknown_fields_calendars_years_and_dates() {
        for (json, expected) in [
            (
                r#"{"CN": {"2028": {"holidays": ["2028-01-01"], "extra": 1}}}"#,
                "unknown field",
            ),
            (
                r#"{"US": {"2028": {"holidays": ["2028-01-01"]}}}"#,
                "unsupported calendar",
            ),
            (
                r#"{"cn": {"2028": {"holidays": ["2028-01-01"]}}}"#,
                "unsupported calendar",
            ),
            (
                r#"{"CN": {"2028": {"holidays": ["2028-01-01"]}, "unknown": {}}}"#,
                "must be a four-digit year",
            ),
            (
                r#"{"CN": {"02028": {"holidays": ["2028-01-01"]}}}"#,
                "must be a four-digit year",
            ),
            (
                r#"{"CN": {"2028": {"holidays": ["2028-02-30"]}}}"#,
                "is not a calendar date",
            ),
            (
                r#"{"CN": {"2028": {"holidays": ["2028-13-01"]}}}"#,
                "is not a calendar date",
            ),
            (
                r#"{"CN": {"2028": {"holidays": ["2028-1-1"]}}}"#,
                "must be YYYY-MM-DD",
            ),
            (
                r#"{"CN": {"2028": {"holidays": ["2029-01-01"]}}}"#,
                "is not in year 2028",
            ),
            (
                r#"{"CN": {"2028": {"holidays": ["2028-01-01", "2028-01-01"]}}}"#,
                "repeats its holidays date",
            ),
            (
                r#"{"CN": {"2028": {"holidays": ["2028-01-01"], "workdays": ["2028-01-01"]}}}"#,
                "is both a holiday and a workday",
            ),
            (
                r#"{"CN": {"2028": {"holidays": [], "workdays": []}}}"#,
                "names no holidays or workdays",
            ),
            (
                r#"{"CN": {"2028": {"workdays": ["2028-01-01T00:00:00Z"]}}}"#,
                "must be YYYY-MM-DD",
            ),
        ] {
            let error = CalendarOverrides::parse(json).unwrap_err();
            assert!(
                error.contains(expected),
                "error {error:?} should mention {expected:?} for {json}"
            );
        }
    }

    #[test]
    fn a_missing_override_file_reports_its_path() {
        let path = std::path::Path::new("/nonexistent/neha-workday-calendars-missing.json");
        let error = CalendarOverrides::load(path).unwrap_err();
        assert!(
            error.contains("neha-workday-calendars-missing.json"),
            "the load error names the file: {error}"
        );
    }

    #[test]
    fn an_override_allows_28_consecutive_non_workdays_and_rejects_more() {
        // 2028-01-10 is a Monday workday, followed by 28 holiday/non-workday
        // dates through Monday 2028-02-07; Tuesday 2028-02-08 is a workday.
        let passing = CalendarOverrides::parse(&override_with_holiday_range(2028, 1, 11, 28))
            .expect("28 consecutive non-workdays stay within the lookahead bound");
        assert_eq!(passing.is_workday(CN_CALENDAR, 2028, 1, 10), (true, true));
        assert_eq!(passing.is_workday(CN_CALENDAR, 2028, 2, 7), (false, true));
        assert_eq!(passing.is_workday(CN_CALENDAR, 2028, 2, 8), (true, true));

        for count in [29, 32] {
            let error = CalendarOverrides::parse(&override_with_holiday_range(2028, 1, 11, count))
                .unwrap_err();
            assert!(
                error.contains("consecutive non-workdays"),
                "{count} non-workdays must be rejected: {error}"
            );
            assert!(error.contains("28"), "{error}");
        }
    }

    #[test]
    fn consecutive_non_workdays_are_counted_across_year_boundaries() {
        // 2028-12-25 is a Monday workday. A run starting Tuesday 2028-12-26
        // through Monday 2029-01-22 is 28 non-workdays across New Year;
        // extending it by one day to Tuesday 2029-01-23 exceeds the limit.
        let passing = CalendarOverrides::parse(&override_with_holiday_range(2028, 12, 26, 28))
            .expect("28 consecutive non-workdays across New Year are accepted");
        assert_eq!(passing.is_workday(CN_CALENDAR, 2028, 12, 25), (true, true));
        assert_eq!(passing.is_workday(CN_CALENDAR, 2028, 12, 26), (false, true));
        assert_eq!(passing.is_workday(CN_CALENDAR, 2029, 1, 22), (false, true));
        assert_eq!(passing.is_workday(CN_CALENDAR, 2029, 1, 23), (true, true));

        let error =
            CalendarOverrides::parse(&override_with_holiday_range(2028, 12, 26, 29)).unwrap_err();
        assert!(
            error.contains("consecutive non-workdays"),
            "29 non-workdays across New Year must be rejected: {error}"
        );
        assert!(error.contains("28"), "{error}");
    }
}
