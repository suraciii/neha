//! Pure Standing Work schedule and wakeup calculations.
//!
//! One injected clock owns every deadline; the projection derives `next_due`,
//! stale queued deadlines, and durable wakeups here without depending on the
//! `bot` runtime or command layer.

use neha::record::{RunOrigin, RunStatus, StandingSchedule, StandingTrigger, parse_standing_time};
use neha::time::{Timestamp, time_zone};

use crate::state::waits::ExpirableWait;
use crate::state::{ColdAccess, ColdStore, State};
use crate::state::{RunView, StandingWorkView};

/// A queued Standing Work Run older than 24 hours is treated as stale.
pub const STALE_MICROS: i64 = 24 * 60 * 60 * 1_000_000;

/// The most calendar days a workdays schedule searches for its next workday.
///
/// China's longest statutory holiday break is under two weeks; the bound
/// prevents a schedule that never matches a workday from looping forever.
pub const WORKDAY_LOOKAHEAD_DAYS: u32 = 32;

/// Whether a committed workday-calendar firing lies beyond the built-in table.
///
/// Built-in years derive the same occurrence grid on every node. A year after
/// [`neha::workday_calendar::BUILTIN_LAST_YEAR`] may use a per-node override
/// file, so replay trusts the committed firing log there instead of
/// re-checking local calendar reachability.
pub(crate) fn workday_occurrence_beyond_builtin(
    trigger: &StandingTrigger,
    scheduled_at: Timestamp,
    time_zone: &str,
) -> bool {
    let StandingTrigger::Schedule(StandingSchedule {
        workdays: Some(workdays),
        ..
    }) = trigger
    else {
        return false;
    };
    if workdays.calendar != neha::workday_calendar::CN_CALENDAR {
        return false;
    }
    local_date(scheduled_at, time_zone)
        .is_some_and(|(year, _, _)| year > neha::workday_calendar::BUILTIN_LAST_YEAR)
}

/// Returns the local calendar date `(year, month, day)` of `at` in the IANA
/// time zone `time_zone_name`.
///
/// Returns `None` for an unknown zone or a date outside the supported range.
fn local_date(at: Timestamp, time_zone_name: &str) -> Option<(u16, u8, u8)> {
    let instant: jiff::Timestamp = at.to_string().parse().ok()?;
    let zone = time_zone(time_zone_name)?;
    let date = instant.to_zoned_datetime(zone).date();
    Some((
        u16::try_from(date.year()).ok()?,
        u8::try_from(date.month()).ok()?,
        u8::try_from(date.day()).ok()?,
    ))
}

/// Reports whether the active workday calendar knows the local year of a
/// Standing Work's next due instant.
///
/// Returns `Some(true)` when a workday schedule's next due date falls in the
/// built-in table or a loaded override year, `Some(false)` when that date
/// falls back to Monday through Friday, and `None` when the schedule is not a
/// workday schedule or has no next due instant.
#[must_use]
pub fn workday_calendar_known(work: &StandingWorkView) -> Option<bool> {
    let StandingTrigger::Schedule(schedule) = &work.trigger else {
        return None;
    };
    let workdays = schedule.workdays.as_ref()?;
    let next_due = work.next_due?;
    Some(
        local_date(next_due, &work.time_zone)
            .is_some_and(|(year, month, day)| is_workday(&workdays.calendar, year, month, day).1),
    )
}

/// Fills [`StandingWorkView::workday_calendar_known`] from the active calendar.
pub fn fill_workday_calendar_known(work: &mut StandingWorkView) {
    work.workday_calendar_known = workday_calendar_known(work);
}

/// Resolves one date through the active workday calendar, or a test override
/// installed for the current thread.
fn is_workday(calendar: &str, year: u16, month: u8, day: u8) -> (bool, bool) {
    #[cfg(test)]
    if let Some(result) = WORKDAY_OVERRIDES.with(|overrides| {
        overrides
            .borrow()
            .as_ref()
            .map(|overrides| overrides.is_workday(calendar, year, month, day))
    }) {
        return result;
    }
    neha::workday_calendar::is_workday(calendar, year, month, day)
}

#[cfg(test)]
thread_local! {
    static WORKDAY_OVERRIDES: std::cell::RefCell<
        Option<neha::workday_calendar::CalendarOverrides>,
    > = const { std::cell::RefCell::new(None) };
}

/// Runs `run` with explicit workday overrides on the current test thread.
#[cfg(test)]
pub(crate) fn with_workday_overrides<R>(
    overrides: neha::workday_calendar::CalendarOverrides,
    run: impl FnOnce() -> R,
) -> R {
    struct Restore(Option<neha::workday_calendar::CalendarOverrides>);
    impl Drop for Restore {
        fn drop(&mut self) {
            WORKDAY_OVERRIDES.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let previous = WORKDAY_OVERRIDES.with(|slot| slot.borrow_mut().replace(overrides));
    let _restore = Restore(previous);
    run()
}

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
                is_workday(calendar, year, month, day).0
            },
        );
    } else {
        return None;
    };
    neha::time::next_local_time(after, zone, None, month_day, hour, minute)
}

/// The latest unhandled due instant at or before `now`.
pub fn latest_due(state: &State, work: &StandingWorkView, now: Timestamp) -> Option<Timestamp> {
    latest_due_with_cold(state, &ColdStore::complete(), work, now)
}

/// The latest unhandled due instant at or before `now`, consulting a cold
/// snapshot for recorded firings.
pub fn latest_due_with_cold<C: ColdAccess>(
    state: &State,
    cold: &C,
    work: &StandingWorkView,
    now: Timestamp,
) -> Option<Timestamp> {
    latest_due_with(work, now, |cursor| {
        cold.standing_fired(work.work, cursor)
            || state.standing_check_exists(work.work, cursor)
            || cold.quiet_check_seen(work.work, cursor)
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
    next_unhandled_with_cold(state, &ColdStore::complete(), work)
}

/// The next unhandled due instant, consulting a cold snapshot for recorded
/// firings.
pub fn next_unhandled_with_cold<C: ColdAccess>(
    state: &State,
    cold: &C,
    work: &StandingWorkView,
) -> Option<Timestamp> {
    let mut cursor = work.next_due?;
    for _ in 0..200_000 {
        if !cold.standing_fired(work.work, cursor)
            && !state.standing_check_exists(work.work, cursor)
            && !cold.quiet_check_seen(work.work, cursor)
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
    next_wakeup_at_with_cold(state, &ColdStore::complete(), now)
}

/// Returns the earliest durable wakeup represented by one projection plus a
/// cold snapshot's pending waits.
pub fn next_wakeup_at_with_cold<C: ColdAccess>(
    state: &State,
    cold: &C,
    now: Timestamp,
) -> Option<Timestamp> {
    next_wakeup_at_with_pending(
        state,
        cold,
        now,
        ExpirableWait::all_pending_with_cold(state, cold),
    )
}

fn next_wakeup_at_with_pending<C: ColdAccess>(
    state: &State,
    cold: &C,
    now: Timestamp,
    pending: impl IntoIterator<Item = (Timestamp, crate::state::waits::ExpirableWaitMeta)>,
) -> Option<Timestamp> {
    let mut next = state
        .standing_work
        .values()
        .filter(|work| !work.paused && !work.done)
        .filter_map(|work| next_unhandled_with_cold(state, cold, work))
        .min();
    for run in state.runs.values() {
        if let Some(stale) = queued_stale_deadline(run)
            && stale > now
        {
            next = Some(next.map_or(stale, |current| current.min(stale)));
        }
    }
    for (at, _) in pending {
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
    next_wakeup_at_including_overdue_with_cold(state, &ColdStore::complete(), now)
}

/// Returns the cold-migration wakeup, including stale queued Standing Runs,
/// consulting a cold snapshot for pending waits.
pub fn next_wakeup_at_including_overdue_with_cold<C: ColdAccess>(
    state: &State,
    cold: &C,
    now: Timestamp,
) -> Option<Timestamp> {
    next_wakeup_at_including_overdue_with_pending(
        state,
        now,
        next_wakeup_at_with_cold(state, cold, now),
    )
}

fn next_wakeup_at_including_overdue_with_pending(
    state: &State,
    now: Timestamp,
    mut next: Option<Timestamp>,
) -> Option<Timestamp> {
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
    use neha::id::Id;
    use neha::record::{StandingDaily, StandingSchedule, StandingTrigger, StandingWorkdays};
    use neha::seq::Seq;

    use super::{
        fill_workday_calendar_known, next_due, with_workday_overrides, workday_calendar_known,
    };
    use crate::state::StandingWorkView;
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

    fn work_view(trigger: StandingTrigger, next_due: Option<Timestamp>) -> StandingWorkView {
        StandingWorkView {
            work: Id::new(),
            bot: Id::new(),
            conversation: Id::new(),
            creator: Id::new(),
            name: "Workday morning".to_owned(),
            trigger,
            prompt: "Prepare the lesson plan.".to_owned(),
            prompt_author: None,
            time_zone: "Asia/Shanghai".to_owned(),
            paused: false,
            done: false,
            next_due,
            failures: 0,
            seq: Seq::ZERO,
            trigger_generation: 0,
            last_failed_run: None,
            fingerprint: None,
            can_manage: None,
            workday_calendar_known: None,
        }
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

    #[test]
    fn workday_calendar_known_tracks_the_active_table() {
        let builtin = work_view(workdays("CN", "07:30"), Some(at("2026-02-13T00:00:00Z")));
        assert_eq!(workday_calendar_known(&builtin), Some(true));

        let beyond = work_view(workdays("CN", "07:30"), Some(at("2028-01-03T07:30:00Z")));
        assert_eq!(workday_calendar_known(&beyond), Some(false));
        let overrides = neha::workday_calendar::CalendarOverrides::parse(
            r#"{"CN": {"2028": {"holidays": ["2028-01-03"]}}}"#,
        )
        .expect("a valid 2028 override");
        assert_eq!(
            with_workday_overrides(overrides, || workday_calendar_known(&beyond)),
            Some(true)
        );

        let daily = work_view(
            StandingTrigger::Schedule(StandingSchedule {
                daily: Some(StandingDaily {
                    time: "07:30".to_owned(),
                }),
                ..StandingSchedule::default()
            }),
            Some(at("2026-02-13T00:00:00Z")),
        );
        assert_eq!(workday_calendar_known(&daily), None);
        assert_eq!(
            workday_calendar_known(&work_view(workdays("CN", "07:30"), None)),
            None
        );
    }

    #[test]
    fn standing_work_view_serializes_calendar_known_and_accepts_old_payloads() {
        let mut view = work_view(workdays("CN", "07:30"), Some(at("2026-02-13T00:00:00Z")));
        let legacy = serde_json::to_value(&view).expect("a Standing Work serializes");
        assert!(
            legacy.get("workday_calendar_known").is_none(),
            "an unfilled view omits the optional field: {legacy}"
        );
        let old: StandingWorkView =
            serde_json::from_value(legacy).expect("an old payload without the field decodes");
        assert_eq!(old.workday_calendar_known, None);
        assert_eq!(old.work, view.work);

        fill_workday_calendar_known(&mut view);
        assert_eq!(view.workday_calendar_known, Some(true));
        let filled = serde_json::to_value(&view).expect("a filled view serializes");
        assert_eq!(filled["workday_calendar_known"], serde_json::json!(true));
        let decoded: StandingWorkView =
            serde_json::from_value(filled).expect("a filled view decodes");
        assert_eq!(decoded, view);

        let mut daily = work_view(
            StandingTrigger::Schedule(StandingSchedule {
                daily: Some(StandingDaily {
                    time: "07:30".to_owned(),
                }),
                ..StandingSchedule::default()
            }),
            Some(at("2026-02-13T00:00:00Z")),
        );
        fill_workday_calendar_known(&mut daily);
        assert_eq!(daily.workday_calendar_known, None);
        let daily_json = serde_json::to_value(&daily).expect("a daily view serializes");
        assert!(daily_json.get("workday_calendar_known").is_none());

        // A persisted row written before this field existed decodes with the
        // default and keeps its legacy representation.
        let dto: crate::entities::dto::StandingWorkDto =
            serde_json::from_value(serde_json::json!({
                "work": view.work,
                "bot": view.bot,
                "conversation": view.conversation,
                "creator": view.creator,
                "name": "old",
                "trigger": {"kind": "schedule", "workdays": {"calendar": "CN", "time": "07:30"}},
                "prompt": "old prompt",
                "time_zone": "Asia/Shanghai",
                "paused": false,
                "done": false,
                "next_due": "2026-02-13T00:00:00Z",
                "failures": 0,
                "seq": "1",
            }))
            .expect("an old DTO row without the field decodes");
        assert_eq!(dto.workday_calendar_known, None);
        let stored = StandingWorkView::from(dto);
        assert_eq!(stored.workday_calendar_known, None);
        assert_eq!(stored.work, view.work);
    }

    #[test]
    fn local_dates_use_the_saved_zone() {
        let at: Timestamp = "2027-12-31T23:30:00Z".parse().unwrap();
        assert_eq!(super::local_date(at, "Asia/Shanghai"), Some((2028, 1, 1)));
        assert_eq!(super::local_date(at, "UTC"), Some((2027, 12, 31)));
        assert_eq!(super::local_date(at, "Not/A_Zone"), None);
    }
}
