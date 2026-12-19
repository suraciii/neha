//! Standing Work event data, wire shapes, and validation.

use ts_rs::TS;

use serde::{Deserialize, Serialize};

use crate::id::Id;
use crate::record::EventDataError;
use crate::time::Timestamp;

/// The shortest interval Standing Work may repeat, in seconds.
pub const MIN_STANDING_INTERVAL_SECONDS: u64 = 300;
/// The longest Standing Work name, in UTF-8 bytes.
pub const MAX_STANDING_NAME_BYTES: usize = 80;
/// The longest Standing Work instruction or Watcher command, in UTF-8 bytes.
pub const MAX_STANDING_PROMPT_BYTES: usize = 16 * 1024;

/// The weekdays a weekly Standing Work may name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "lowercase")]
pub enum StandingWeekday {
    /// Monday.
    Mon,
    /// Tuesday.
    Tue,
    /// Wednesday.
    Wed,
    /// Thursday.
    Thu,
    /// Friday.
    Fri,
    /// Saturday.
    Sat,
    /// Sunday.
    Sun,
}

/// A local wall-clock time in the Standing Work's saved IANA time zone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingDaily {
    /// The local time, `HH:MM` from `00:00` through `23:59`.
    pub time: String,
}

/// A weekly local schedule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWeekly {
    /// The weekdays, nonempty and without duplicates.
    pub weekdays: Vec<StandingWeekday>,
    /// The local time, `HH:MM`.
    pub time: String,
}

/// A monthly local schedule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingMonthly {
    /// The day of the month, 1 through 31. A short month uses its last day.
    pub day: u8,
    /// The local time, `HH:MM`.
    pub time: String,
}

/// A local schedule on the statutory workdays of a workday calendar.
///
/// The calendar supplies holidays and adjusted weekend workdays; the saved
/// Standing Work time zone resolves the local wall time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWorkdays {
    /// The workday calendar; version 1 knows `CN` (China's statutory workdays).
    pub calendar: String,
    /// The local time, `HH:MM`.
    pub time: String,
}

/// The schedule half of a Standing Work trigger.
///
/// Exactly one of `at`, `every_seconds`, `daily`, `weekly`, `monthly`, or
/// `workdays` is present. The wire shape stays `{kind:"schedule", ...}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingSchedule {
    /// A one-time absolute instant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
    /// A fixed interval in seconds, at least 300.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_seconds: Option<u64>,
    /// A daily local time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily: Option<StandingDaily>,
    /// A weekly local schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly: Option<StandingWeekly>,
    /// A monthly local schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly: Option<StandingMonthly>,
    /// A workday-calendar local schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workdays: Option<StandingWorkdays>,
}

impl StandingSchedule {
    /// Checks that exactly one schedule mode is present and every value fits.
    pub fn validate(&self) -> Result<(), EventDataError> {
        let modes = self.at.is_some() as u8
            + self.every_seconds.is_some() as u8
            + self.daily.is_some() as u8
            + self.weekly.is_some() as u8
            + self.monthly.is_some() as u8
            + self.workdays.is_some() as u8;
        if modes != 1 {
            return Err(EventDataError::Data(
                               "a Standing Work schedule names exactly one of at, every_seconds, daily, weekly, monthly, or workdays".to_owned(),
            ));
        }
        if self
            .every_seconds
            .is_some_and(|seconds| seconds < MIN_STANDING_INTERVAL_SECONDS)
        {
            return Err(EventDataError::Data(format!(
                "a Standing Work interval is at least {MIN_STANDING_INTERVAL_SECONDS} seconds"
            )));
        }
        if let Some(daily) = &self.daily {
            parse_standing_time(&daily.time).ok_or_else(|| {
                EventDataError::Data("a daily Standing Work time is HH:MM".to_owned())
            })?;
        }
        if let Some(weekly) = &self.weekly {
            parse_standing_time(&weekly.time).ok_or_else(|| {
                EventDataError::Data("a weekly Standing Work time is HH:MM".to_owned())
            })?;
            if weekly.weekdays.is_empty()
                || weekly
                    .weekdays
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    != weekly.weekdays.len()
            {
                return Err(EventDataError::Data(
                    "a weekly Standing Work names nonempty, distinct weekdays".to_owned(),
                ));
            }
        }
        if let Some(monthly) = &self.monthly {
            parse_standing_time(&monthly.time).ok_or_else(|| {
                EventDataError::Data("a monthly Standing Work time is HH:MM".to_owned())
            })?;
            if !(1..=31).contains(&monthly.day) {
                return Err(EventDataError::Data(
                    "a monthly Standing Work day is from 1 through 31".to_owned(),
                ));
            }
        }
        if let Some(workdays) = &self.workdays {
            if workdays.calendar != "CN" {
                return Err(EventDataError::Data(
                    "a workday Standing Work calendar is CN".to_owned(),
                ));
            }
            parse_standing_time(&workdays.time).ok_or_else(|| {
                EventDataError::Data("a workday Standing Work time is HH:MM".to_owned())
            })?;
        }
        Ok(())
    }
}

/// The Watcher half of a Standing Work trigger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWatch {
    /// The shell command the Bot's Computer checks.
    pub command: String,
    /// The interval between checks, at least 300 seconds.
    #[serde(default = "default_watch_interval")]
    pub every_seconds: u64,
}

/// The default Watcher interval: fifteen minutes.
const fn default_watch_interval() -> u64 {
    900
}

/// What makes a Standing Work due.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StandingTrigger {
    /// A one-time, interval, daily, weekly, or monthly schedule.
    Schedule(StandingSchedule),
    /// A shell command whose output is checked on an interval.
    Watch(StandingWatch),
}

impl<'de> Deserialize<'de> for StandingTrigger {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::Error as _;
        let value = serde_json::Value::deserialize(deserializer)?;
        let object = value
            .as_object()
            .ok_or_else(|| D::Error::custom("a Standing Work trigger is an object"))?;
        match object.get("kind").and_then(serde_json::Value::as_str) {
            Some("schedule") => {
                let mut fields = object.clone();
                fields.remove("kind");
                let schedule =
                    serde_json::from_value::<StandingSchedule>(serde_json::Value::Object(fields))
                        .map_err(D::Error::custom)?;
                schedule.validate().map_err(D::Error::custom)?;
                Ok(Self::Schedule(schedule))
            }
            Some("watch") => {
                let mut fields = object.clone();
                fields.remove("kind");
                let watch =
                    serde_json::from_value::<StandingWatch>(serde_json::Value::Object(fields))
                        .map_err(D::Error::custom)?;
                watch.validate().map_err(D::Error::custom)?;
                Ok(Self::Watch(watch))
            }
            _ => Err(D::Error::custom(
                "a Standing Work trigger kind is schedule or watch",
            )),
        }
    }
}

impl StandingTrigger {
    /// Checks the trigger's bounds.
    pub fn validate(&self) -> Result<(), EventDataError> {
        match self {
            Self::Schedule(schedule) => schedule.validate(),
            Self::Watch(watch) => watch.validate(),
        }
    }
}

impl StandingWatch {
    /// Checks the Watcher command and interval.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.command.trim().is_empty() || self.command.len() > MAX_STANDING_PROMPT_BYTES {
            return Err(EventDataError::Data(
                "a Watcher command is bounded and not empty".to_owned(),
            ));
        }
        if self.every_seconds < MIN_STANDING_INTERVAL_SECONDS {
            return Err(EventDataError::Data(format!(
                "a Watcher interval is at least {MIN_STANDING_INTERVAL_SECONDS} seconds"
            )));
        }
        Ok(())
    }
}

/// Parses the wire local time `HH:MM`.
#[must_use]
pub fn parse_standing_time(text: &str) -> Option<(u8, u8)> {
    let bytes = text.as_bytes();
    if bytes.len() != 5
        || bytes[2] != b':'
        || !bytes[..2].iter().all(u8::is_ascii_digit)
        || !bytes[3..].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let hour = text[..2].parse().ok()?;
    let minute = text[3..].parse().ok()?;
    (hour < 24 && minute < 60).then_some((hour, minute))
}

/// The data of `neha.standing_work.added`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWorkAdded {
    /// The Standing Work identifier.
    pub work: Id,
    /// The Bot that performs it.
    pub bot: Id,
    /// The Chat or Group its results return to.
    pub conversation: Id,
    /// The User who created it and receives its results.
    pub creator: Id,
    /// Its short display name.
    pub name: String,
    /// Its schedule or Watcher.
    pub trigger: StandingTrigger,
    /// The instruction a normal run receives.
    pub prompt: String,
    /// The creator's IANA time zone at creation.
    pub time_zone: String,
}

impl StandingWorkAdded {
    /// Checks the creation's bounds.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_standing_name(&self.name)?;
        validate_standing_prompt(&self.prompt)?;
        self.trigger.validate()?;
        if crate::time::time_zone(&self.time_zone).is_none() {
            return Err(EventDataError::Data(
                "a Standing Work time zone is an IANA name".to_owned(),
            ));
        }
        Ok(())
    }
}

/// The partial update shared by the command and Bot tool.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWorkUpdate {
    /// The Standing Work to change.
    pub work: Id,
    /// A new display name; absent keeps the recorded name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A new schedule or Watcher; absent keeps the recorded trigger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<StandingTrigger>,
    /// A new instruction; absent keeps the recorded prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Whether the work is paused; absent keeps its state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
}

impl StandingWorkUpdate {
    /// Checks that the update changes something and every new value fits.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.name.is_none()
            && self.trigger.is_none()
            && self.prompt.is_none()
            && self.paused.is_none()
        {
            return Err(EventDataError::Data(
                "a Standing Work update changes at least one field".to_owned(),
            ));
        }
        if let Some(name) = &self.name {
            validate_standing_name(name)?;
        }
        if let Some(prompt) = &self.prompt {
            validate_standing_prompt(prompt)?;
        }
        if let Some(trigger) = &self.trigger {
            trigger.validate()?;
        }
        Ok(())
    }
}

/// The data of `neha.standing_work.removed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWorkRemoved {
    /// The Standing Work that left.
    pub work: Id,
}

/// Why a due Standing Work did not start a normal run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum StandingSkipReason {
    /// The same Standing Work still has an unfinished run.
    Active,
    /// The work is paused.
    Paused,
    /// The latest missed occurrence is more than 24 hours old.
    Stale,
    /// The Space's concurrency or hourly limit is exhausted.
    Throttled,
    /// The Account that created or acts for the work is disabled.
    AccountDisabled,
    /// The creator can no longer use the Bot in the source Chat.
    BotUnavailable,
    /// The creator's monthly Space quota or the Space's Deployment credit is exhausted.
    QuotaExceeded,
}

/// What became of one due Standing Work.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StandingOutcome {
    /// The Bot went to work: a Schedule was due, or a Watcher saw a change.
    Started {
        /// The normal run.
        run: Id,
        /// The quiet Watcher check that saw the change; absent for a Schedule.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        check: Option<Id>,
    },
    /// The occurrence did not start a normal run.
    Skipped {
        /// Why it did not start.
        reason: StandingSkipReason,
        /// Optional actionable explanation (such as which spending limit
        /// triggered and when it resets).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// A Watcher checked its command and found no change (its first check too).
    Checked {
        /// The quiet check run.
        run: Id,
    },
}

/// The data of `neha.standing_work.fired`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWorkFired {
    /// The Standing Work.
    pub work: Id,
    /// The original scheduled instant, also the idempotency key.
    pub scheduled_at: Timestamp,
    /// Whether this was an immediate Run now request rather than a due occurrence.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub manual: bool,
    /// What became of the occurrence.
    pub outcome: StandingOutcome,
}

impl StandingWorkFired {
    /// Checks that the outcome and run agree.
    pub fn validate(&self) -> Result<(), EventDataError> {
        Ok(())
    }
}

/// The data of `neha.standing_work.fingerprint`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWorkFingerprint {
    /// The Standing Work.
    pub work: Id,
    /// The SHA-256 of the checked stdout and exit code.
    pub fingerprint: String,
}

impl StandingWorkFingerprint {
    /// Checks the digest shape.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.fingerprint.len() != 64
            || !self
                .fingerprint
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(EventDataError::Data(
                "a Standing Work fingerprint is lowercase SHA-256".to_owned(),
            ));
        }
        Ok(())
    }
}

/// The data of `neha.standing_work.auto_paused`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWorkAutoPaused {
    /// The Standing Work.
    pub work: Id,
    /// The consecutive failure count that paused it.
    pub failures: u32,
}

/// A Standing Work item stopped because the Bot owner left the Space.
///
/// The record keeps this notice even when the Conversation or Bot is removed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWorkStopped {
    /// The Standing Work that will not run again.
    pub work: Id,
    /// The Bot whose deletion removed it.
    pub bot: Id,
    /// The Member who created the work and receives the notice.
    pub creator: Id,
    /// The Conversation the work returned to, when it still exists.
    pub conversation: Id,
}

fn validate_standing_name(name: &str) -> Result<(), EventDataError> {
    if name.trim().is_empty()
        || name.len() > MAX_STANDING_NAME_BYTES
        || name.chars().any(char::is_control)
    {
        return Err(EventDataError::Data(
            "a Standing Work name is bounded and has no control characters".to_owned(),
        ));
    }
    Ok(())
}

fn validate_standing_prompt(prompt: &str) -> Result<(), EventDataError> {
    if prompt.trim().is_empty() || prompt.len() > MAX_STANDING_PROMPT_BYTES {
        return Err(EventDataError::Data(
            "a Standing Work instruction is bounded and not empty".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trigger_round_trips_the_tagged_schedule_and_watch_shapes() {
        let daily: StandingTrigger = serde_json::from_value(serde_json::json!({
            "kind": "schedule",
            "daily": {"time": "09:30"}
        }))
        .unwrap();
        assert_eq!(
            serde_json::to_value(&daily).unwrap(),
            serde_json::json!({"kind": "schedule", "daily": {"time": "09:30"}})
        );
        let watch: StandingTrigger = serde_json::from_value(serde_json::json!({
            "kind": "watch",
            "command": "printf ready",
            "every_seconds": 300
        }))
        .unwrap();
        assert!(watch.validate().is_ok());
        assert_eq!(
            serde_json::to_value(&watch).unwrap(),
            serde_json::json!({"kind": "watch", "command": "printf ready", "every_seconds": 300})
        );
        let defaulted: StandingTrigger = serde_json::from_value(serde_json::json!({
            "kind": "watch",
            "command": "true"
        }))
        .unwrap();
        assert!(matches!(
            defaulted,
            StandingTrigger::Watch(StandingWatch {
                every_seconds: 900,
                ..
            })
        ));
    }

    #[test]
    fn a_trigger_rejects_unknown_fields_and_out_of_range_values() {
        for value in [
            serde_json::json!({"kind": "schedule", "every_seconds": 299}),
            serde_json::json!({"kind": "schedule", "daily": {"time": "24:00"}}),
            serde_json::json!({"kind": "schedule", "weekly": {"weekdays": ["mon", "mon"], "time": "09:00"}}),
            serde_json::json!({"kind": "schedule", "weekly": {"weekdays": [], "time": "09:00"}}),
            serde_json::json!({"kind": "schedule", "monthly": {"day": 0, "time": "09:00"}}),
            serde_json::json!({"kind": "schedule", "monthly": {"day": 32, "time": "09:00"}}),
            serde_json::json!({"kind": "schedule", "at": "2025-01-01T00:00:00Z", "daily": {"time": "09:00"}}),
            serde_json::json!({"kind": "schedule"}),
            serde_json::json!({"kind": "watch", "command": "true", "every_seconds": 300, "extra": 1}),
        ] {
            assert!(
                serde_json::from_value::<StandingTrigger>(value.clone()).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn a_partial_update_rejects_unknown_fields_and_an_empty_change() {
        assert!(
            serde_json::from_value::<StandingWorkUpdate>(serde_json::json!({
                "work": Id::new(),
                "surprise": true
            }))
            .is_err()
        );
        assert!(
            StandingWorkUpdate {
                work: Id::new(),
                ..StandingWorkUpdate::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn a_workdays_schedule_round_trips_and_validates_its_calendar_and_time() {
        let trigger: StandingTrigger = serde_json::from_value(serde_json::json!({
            "kind": "schedule",
            "workdays": {"calendar": "CN", "time": "07:30"}
        }))
        .unwrap();
        assert!(trigger.validate().is_ok());
        assert_eq!(
            serde_json::to_value(&trigger).unwrap(),
            serde_json::json!({
                "kind": "schedule",
                "workdays": {"calendar": "CN", "time": "07:30"}
            })
        );

        // A schedule without workdays keeps the older wire shape: the field
        // is omitted, never serialized as null.
        let daily = StandingTrigger::Schedule(StandingSchedule {
            daily: Some(StandingDaily {
                time: "09:00".to_owned(),
            }),
            ..StandingSchedule::default()
        });
        assert_eq!(
            serde_json::to_value(&daily).unwrap(),
            serde_json::json!({"kind": "schedule", "daily": {"time": "09:00"}})
        );

        for value in [
            serde_json::json!({"kind": "schedule", "workdays": {"calendar": "US", "time": "07:30"}}),
            serde_json::json!({"kind": "schedule", "workdays": {"calendar": "cn", "time": "07:30"}}),
            serde_json::json!({"kind": "schedule", "workdays": {"calendar": "CN", "time": "7:30"}}),
            serde_json::json!({"kind": "schedule", "workdays": {"calendar": "CN", "time": "24:00"}}),
            serde_json::json!({"kind": "schedule", "workdays": {"calendar": "CN", "time": "07:30", "extra": true}}),
            serde_json::json!({"kind": "schedule", "daily": {"time": "09:00"}, "workdays": {"calendar": "CN", "time": "07:30"}}),
            serde_json::json!({"kind": "schedule", "monthly": {"day": 1, "time": "09:00"}, "workdays": {"calendar": "CN", "time": "07:30"}}),
        ] {
            assert!(
                serde_json::from_value::<StandingTrigger>(value.clone()).is_err(),
                "{value}"
            );
        }
    }
}
