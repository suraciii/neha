//! Pure Standing Work schedule and wakeup calculations.
//!
//! One injected clock owns every deadline; the projection derives `next_due`,
//! stale queued deadlines, and durable wakeups here without depending on the
//! `bot` runtime or command layer.

use neha::record::{RunOrigin, RunStatus, StandingSchedule, StandingTrigger, parse_standing_time};
use neha::time::{Timestamp, time_zone};

#[cfg(any(feature = "postgres", test))]
use crate::state::State;
#[cfg(any(feature = "postgres", test))]
use crate::state::waits::ExpirableWait;
use crate::state::{RunView, StandingWorkView};

/// A queued Standing Work Run older than 24 hours is treated as stale.
pub(crate) const STALE_MICROS: i64 = 24 * 60 * 60 * 1_000_000;

/// Returns the next due instant strictly after `after`.
///
/// Monthly schedules clamp a missing day to the month's last day. Local times
/// are resolved in the saved IANA zone, so daily and weekly work follows DST.
pub(crate) fn next_due(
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
    } else {
        return None;
    };
    neha::time::next_local_time(after, zone, None, month_day, hour, minute)
}

/// The latest unhandled due instant at or before `now`.
#[cfg(test)]
pub(crate) fn latest_due(
    state: &State,
    work: &StandingWorkView,
    now: Timestamp,
) -> Option<Timestamp> {
    latest_due_with(work, now, |cursor| {
        state.standing_fired(work.work, cursor) || state.standing_check_exists(work.work, cursor)
    })
}

/// The latest unhandled due instant at or before `now`, using a caller-supplied
/// predicate for already-handled occurrences.
pub(crate) fn latest_due_with(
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
#[cfg(any(feature = "postgres", test))]
pub(crate) fn next_unhandled(state: &State, work: &StandingWorkView) -> Option<Timestamp> {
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
pub(crate) fn queued_stale_deadline(run: &RunView) -> Option<Timestamp> {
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
#[cfg(any(feature = "postgres", test))]
pub(crate) fn next_wakeup_at(state: &State, now: Timestamp) -> Option<Timestamp> {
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
#[cfg(any(feature = "postgres", test))]
#[doc(hidden)]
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
