//! Pure Standing Work schedule and wakeup calculations.
//!
//! One injected clock owns every deadline; the projection derives `next_due`,
//! stale queued deadlines, and durable wakeups here without depending on the
//! `bot` runtime or command layer.

use neha::record::{RunOrigin, RunStatus, StandingSchedule, StandingTrigger, parse_standing_time};
use neha::time::{Timestamp, time_zone};

use crate::state::State;
use crate::state::waits::ExpirableWait;
use crate::state::{RunView, StandingWorkView};

/// A queued Standing Work Run older than 24 hours is treated as stale.
pub const STALE_MICROS: i64 = 24 * 60 * 60 * 1_000_000;

/// The most calendar days a workdays schedule searches for its next workday.
///
/// China's longest statutory holiday break is under two weeks; the bound
/// prevents a schedule that never matches a workday from looping forever.
pub const WORKDAY_LOOKAHEAD_DAYS: u32 = 32;

/// Returns the next due instant strictly after `after`.
///
/// Monthly schedules clamp a missing day to the month's last day. Local times
/// are resolved in the saved IANA zone, so daily, weekly, and workday
/// schedules follow DST. A workdays schedule visits the calendar's workdays
/// strictly after `after` with the local `HH:MM` time, bounded to
/// [`WORKDAY_LOOKAHEAD_DAYS`] calendar days.
pub fn next_due(
    trigger: &StandingTrigger,
    after: Timestamp,
    time_zone_name: &str,
) -> Option<Timestamp> {
    let zone = time_zone(time_zone_name)?;
    let seconds = match trigger {
        StandingTrigger::Watch(watch) => Some(watch.every_seconds),
        StandingTrigger::Schedule(StandingSchedule {
            every_seconds: Some(seconds),
            ..
        }) => Some(*seconds),
        _ => None,
    };
    if let Some(seconds) = seconds {
        let micros = i64::try_from(seconds.checked_mul(1_000_000)?).ok()?;
        return Timestamp::from_microseconds(after.as_microseconds().checked_add(micros)?);
    }
    let StandingTrigger::Schedule(schedule) = trigger else {
        return None;
    };
    if let Some(at) = schedule.at {
        return (at > after).then_some(at);
    }
    let (hour, minute, month_day) = if let Some(daily) = &schedule.daily {
        let (hour, minute) = parse_standing_time(&daily.time)?;
        (hour, minute, None)
    } else if let Some(weekly) = &schedule.weekly {
        let (hour, minute) = parse_standing_time(&weekly.time)?;
        return weekly
            .weekdays
            .iter()
            .filter_map(|day| {
                let weekday = match day {
                    neha::record::StandingWeekday::Mon => 1,
                    neha::record::StandingWeekday::Tue => 2,
                    neha::record::StandingWeekday::Wed => 3,
                    neha::record::StandingWeekday::Thu => 4,
                    neha::record::StandingWeekday::Fri => 5,
                    neha::record::StandingWeekday::Sat => 6,
                    neha::record::StandingWeekday::Sun => 7,
                };
                neha::time::next_local_time(after, zone.clone(), Some(weekday), None, hour, minute)
            })
            .min();
    } else if let Some(monthly) = &schedule.monthly {
        let (hour, minute) = parse_standing_time(&monthly.time)?;
        (hour, minute, Some(monthly.day))
    } else if let Some(workdays) = &schedule.workdays {
        let (hour, minute) = parse_standing_time(&workdays.time)?;
        let calendar = workdays.calendar.as_str();
        return neha::time::next_local_time_on_day(
            after,
            zone,
            WORKDAY_LOOKAHEAD_DAYS,
            hour,
            minute,
            |date| {
                let (Ok(year), Ok(month), Ok(day)) = (
                    u16::try_from(date.year()),
                    u8::try_from(date.month()),
                    u8::try_from(date.day()),
                ) else {
                    return false;
                };
                neha::workday_calendar::is_workday(calendar, year, month, day).0
            },
        );
    } else {
        return None;
    };
    neha::time::next_local_time(after, zone, None, month_day, hour, minute)
}

/// The latest unhandled due instant at or before `now`.
pub fn latest_due(state: &State, work: &StandingWorkView, now: Timestamp) -> Option<Timestamp> {
    latest_due_with(work, now, |cursor| {
        state.standing_fired(work.work, cursor) || state.standing_check_exists(work.work, cursor)
    })
}

/// The latest unhandled due instant at or before `now`, using a caller-supplied
/// predicate for already-handled occurrences.
pub fn latest_due_with(
    work: &StandingWorkView,
    now: Timestamp,
    mut is_handled: impl FnMut(Timestamp) -> bool,
) -> Option<Timestamp> {
    let mut cursor = work.next_due?;
    let mut latest = None;
    for _ in 0..200_000 {
        if cursor > now {
            break;
        }
        if !is_handled(cursor) {
            latest = Some(cursor);
        }
        let Some(next) = next_due(&work.trigger, cursor, &work.time_zone) else {
            break;
        };
        cursor = next;
    }
    latest
}

/// The next unhandled due instant, used to re-arm after a throttled occurrence.
pub fn next_unhandled(state: &State, work: &StandingWorkView) -> Option<Timestamp> {
    let mut cursor = work.next_due?;
    for _ in 0..200_000 {
        if !state.standing_fired(work.work, cursor)
            && !state.standing_check_exists(work.work, cursor)
        {
            return Some(cursor);
        }
        cursor = next_due(&work.trigger, cursor, &work.time_zone)?;
    }
    None
}

/// Returns the stale-run expiry deadline for an unstarted queued Standing Work Run.
pub fn queued_stale_deadline(run: &RunView) -> Option<Timestamp> {
    if run.origin == RunOrigin::StandingWork
        && run.status == RunStatus::Queued
        && run.started.is_none()
        && let Some(at) = run.standing_scheduled_at
    {
        Some(
            Timestamp::from_microseconds(at.as_microseconds().saturating_add(STALE_MICROS))
                .unwrap_or(Timestamp::UNIX_EPOCH),
        )
    } else {
        None
    }
}

/// Returns the earliest durable wakeup represented by one projection.
pub fn next_wakeup_at(state: &State, now: Timestamp) -> Option<Timestamp> {
    let mut next = state
        .standing_work
        .values()
        .filter(|work| !work.paused && !work.done)
        .filter_map(|work| next_unhandled(state, work))
        .min();
    for run in state.runs.values() {
        if let Some(stale) = queued_stale_deadline(run)
            && stale > now
        {
            next = Some(next.map_or(stale, |current| current.min(stale)));
        }
    }
    for (at, _) in ExpirableWait::all_pending(state) {
        next = Some(next.map_or(at, |current| current.min(at)));
    }
    next
}

/// Returns the cold-migration wakeup, including stale queued Standing Runs.
///
/// Runtime scanning has a separate stale-run recovery path. An offline
/// migration has no live scanner, so an already-stale queued Standing Run must
/// become due immediately instead of disappearing from the wakeup table.
pub fn next_wakeup_at_including_overdue(state: &State, now: Timestamp) -> Option<Timestamp> {
    let mut next = next_wakeup_at(state, now);
    let mut overdue = false;
    for run in state.runs.values() {
        if let Some(stale) = queued_stale_deadline(run) {
            overdue |= stale <= now;
            next = Some(next.map_or(stale, |current| current.min(stale)));
        }
    }
    if overdue {
        Some(next.map_or(now, |current| current.min(now)))
    } else {
        next
    }
}

#[cfg(test)]
mod tests {
    use neha::record::{StandingSchedule, StandingTrigger, StandingWorkdays};

    use super::next_due;
    use neha::time::Timestamp;

    fn at(text: &str) -> Timestamp {
        text.parse().expect("a test instant")
    }

    fn workdays(calendar: &str, time: &str) -> StandingTrigger {
        StandingTrigger::Schedule(StandingSchedule {
            workdays: Some(StandingWorkdays {
                calendar: calendar.to_owned(),
                time: time.to_owned(),
            }),
            ..StandingSchedule::default()
        })
    }

    #[test]
    fn workdays_follow_china_holidays_and_adjusted_weekend_workdays() {
        let trigger = workdays("CN", "07:30");

        // 2026 Spring Festival: Feb 15-23 are a holiday; Feb 14 (Sat) and
        // Feb 28 (Sat) are adjusted workdays. At 08:00 local on Feb 13 the
        // next 07:30 local occurrence is the Feb 14 adjusted workday.
        assert_eq!(
            next_due(&trigger, at("2026-02-13T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2026-02-13T23:30:00Z"))
        );
        // After the Feb 14 firing the whole holiday week is skipped to Feb 24.
        assert_eq!(
            next_due(&trigger, at("2026-02-14T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2026-02-23T23:30:00Z"))
        );

        // 2026 National Day: Oct 1-7 are a holiday; Oct 8 and Oct 9 are
        // ordinary workdays and Oct 10 (Sat) is an adjusted workday.
        assert_eq!(
            next_due(&trigger, at("2026-09-30T02:00:00Z"), "Asia/Shanghai"),
            Some(at("2026-10-07T23:30:00Z"))
        );
        assert_eq!(
            next_due(&trigger, at("2026-10-08T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2026-10-08T23:30:00Z"))
        );
        assert_eq!(
            next_due(&trigger, at("2026-10-09T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2026-10-09T23:30:00Z"))
        );
        // Sunday Oct 11 is not a workday; Monday Oct 12 is.
        assert_eq!(
            next_due(&trigger, at("2026-10-10T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2026-10-11T23:30:00Z"))
        );

        // 2027 Spring Festival: Feb 5-13 are a holiday; Jan 31 (Sun) and
        // Feb 14 (Sun) are adjusted workdays.
        assert_eq!(
            next_due(&trigger, at("2027-01-30T02:00:00Z"), "Asia/Shanghai"),
            Some(at("2027-01-30T23:30:00Z"))
        );
        assert_eq!(
            next_due(&trigger, at("2027-02-12T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2027-02-13T23:30:00Z"))
        );
        assert_eq!(
            next_due(&trigger, at("2027-02-14T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2027-02-14T23:30:00Z"))
        );

        // 2025 Duanwu: May 31 (Sat) through Jun 2 (Mon) are a holiday.
        assert_eq!(
            next_due(&trigger, at("2025-05-30T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2025-06-02T23:30:00Z"))
        );
        // 2027 Duanwu: Jun 9 is the single holiday day.
        assert_eq!(
            next_due(&trigger, at("2027-06-07T23:29:59Z"), "Asia/Shanghai"),
            Some(at("2027-06-07T23:30:00Z"))
        );
        assert_eq!(
            next_due(&trigger, at("2027-06-07T23:30:00Z"), "Asia/Shanghai"),
            Some(at("2027-06-09T23:30:00Z"))
        );
        assert_eq!(
            next_due(&trigger, at("2027-06-09T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2027-06-09T23:30:00Z"))
        );
    }

    #[test]
    fn workdays_cross_year_boundaries_and_fall_back_beyond_the_table() {
        let trigger = workdays("CN", "07:30");
        // 2025-12-31 is a Wednesday; 2026-01-01..03 are holidays and
        // 2026-01-04 (Sun) is an adjusted workday.
        assert_eq!(
            next_due(&trigger, at("2025-12-31T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2026-01-03T23:30:00Z"))
        );
        assert_eq!(
            next_due(&trigger, at("2026-01-04T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2026-01-04T23:30:00Z"))
        );
        // 2026-12-31 is a Thursday; 2027-01-01..03 are holidays.
        assert_eq!(
            next_due(&trigger, at("2026-12-31T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2027-01-03T23:30:00Z"))
        );
        // 2027-12-31 is a Friday; 2028 is outside the built-in table, so the
        // Monday-to-Friday fallback skips only the weekend.
        assert_eq!(
            next_due(&trigger, at("2027-12-31T00:00:00Z"), "Asia/Shanghai"),
            Some(at("2028-01-02T23:30:00Z"))
        );
        assert_eq!(
            next_due(&trigger, at("2028-01-01T00:00:00Z"), "UTC"),
            Some(at("2028-01-03T07:30:00Z"))
        );
    }

    #[test]
    fn a_workdays_time_is_strictly_after_and_skips_a_nonexistent_dst_time() {
        let trigger = workdays("CN", "07:30");
        assert_eq!(
            next_due(&trigger, at("2026-02-13T23:29:59Z"), "Asia/Shanghai"),
            Some(at("2026-02-13T23:30:00Z"))
        );
        // At exactly 07:30 local the occurrence is due; the next one is the
        // next workday after the holiday break.
        assert_eq!(
            next_due(&trigger, at("2026-02-13T23:30:00Z"), "Asia/Shanghai"),
            Some(at("2026-02-23T23:30:00Z"))
        );

        // Israel moves its clock from 02:00 to 03:00 on Friday 2025-03-28, so
        // 02:30 that day does not exist and is skipped to Monday 2025-03-31.
        let dst = workdays("CN", "02:30");
        assert_eq!(
            next_due(&dst, at("2025-03-27T12:00:00Z"), "Asia/Jerusalem"),
            Some(at("2025-03-30T23:30:00Z"))
        );

        // An invalid local time never resolves.
        assert_eq!(
            next_due(&workdays("CN", "7:30"), at("2026-02-13T00:00:00Z"), "UTC"),
            None
        );
    }
}
