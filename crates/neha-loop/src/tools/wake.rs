//! Schema and parser for the built-in `schedule_wake` tool.
//!
//! `schedule_wake` arms or cancels a single one-shot deferred self-wake for the
//! current Chat, Group Thread, or Board Task so the Bot can follow up on
//! external async state (CI checks, auto-merge, deployments) without sleeping
//! in a shell or creating a permanent Space Automation.

use neha::tool::SCHEDULE_WAKE;
use serde::Deserialize;
use serde_json::json;

use crate::model::ToolSpec;

/// Minimum allowed delay for `schedule_wake` in seconds.
pub const MIN_WAKE_DELAY_SECS: u32 = 30;
/// Maximum allowed delay for `schedule_wake` in seconds.
pub const MAX_WAKE_DELAY_SECS: u32 = 3_600;
/// Maximum character length of a `schedule_wake` reason.
pub const MAX_WAKE_REASON_CHARS: usize = 160;

/// What one `schedule_wake` tool call asks the Space to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleWakeCall {
    /// Arm (or overwrite) the single deferred wake slot for this conversation
    /// or Thread.
    Schedule {
        /// Delay in seconds (`30..=3600`).
        delay_seconds: u32,
        /// Short reason shown in the quiet status line and delivered on wake.
        reason: String,
    },
    /// Cancel any pending deferred wake in this conversation or Thread.
    Cancel,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleWakeArguments {
    #[serde(default)]
    delay_seconds: Option<u32>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    cancel: bool,
}

/// Returns the tool specification for `schedule_wake`.
#[must_use]
pub fn spec() -> ToolSpec {
    ToolSpec {
        name: SCHEDULE_WAKE.to_owned(),
        description: "Arm or cancel one deferred self-wake for this Chat, Thread, or Task \
                      (30-3600s) to check external async state like CI, auto-merge, or deploys \
                      without shell sleep or a permanent Automation. Re-arming overwrites; \
                      human messages or Task closure cancel it."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "delay_seconds": {
                    "type": "integer",
                    "minimum": MIN_WAKE_DELAY_SECS,
                    "maximum": MAX_WAKE_DELAY_SECS,
                    "description": "Seconds to wait before waking up again (30 to 3600). Required unless cancel is true."
                },
                "reason": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_WAKE_REASON_CHARS,
                    "description": "Short reason for the follow-up shown in the Thread status line and delivered when waking (1 to 160 characters). Required unless cancel is true."
                },
                "cancel": {
                    "type": "boolean",
                    "description": "Set true to cancel the current pending wake in this Chat or Thread."
                }
            },
            "additionalProperties": false
        }),
    }
}

/// Parses one `schedule_wake` tool call's JSON arguments.
pub(super) fn parse(arguments: &str) -> Result<ScheduleWakeCall, String> {
    let parsed: ScheduleWakeArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    if parsed.cancel {
        if parsed.delay_seconds.is_some() || parsed.reason.is_some() {
            return Err(
                "schedule_wake with cancel=true must not also pass delay_seconds or reason"
                    .to_owned(),
            );
        }
        return Ok(ScheduleWakeCall::Cancel);
    }
    let Some(delay_seconds) = parsed.delay_seconds else {
        return Err("schedule_wake requires delay_seconds (30 to 3600)".to_owned());
    };
    if !(MIN_WAKE_DELAY_SECS..=MAX_WAKE_DELAY_SECS).contains(&delay_seconds) {
        return Err(format!(
            "schedule_wake delay_seconds must be between {MIN_WAKE_DELAY_SECS} and {MAX_WAKE_DELAY_SECS}"
        ));
    }
    let reason = parsed
        .reason
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if reason.is_empty() {
        return Err("schedule_wake requires a non-empty reason".to_owned());
    }
    if reason.chars().count() > MAX_WAKE_REASON_CHARS {
        return Err(format!(
            "schedule_wake reason must be at most {MAX_WAKE_REASON_CHARS} characters"
        ));
    }
    Ok(ScheduleWakeCall::Schedule {
        delay_seconds,
        reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_wake_parser_enforces_bounds_and_cancel_exclusivity() {
        assert_eq!(
            parse(r#"{"delay_seconds": 120, "reason": "  Wait for\nCI  checks  "}"#).unwrap(),
            ScheduleWakeCall::Schedule {
                delay_seconds: 120,
                reason: "Wait for CI checks".to_owned(),
            }
        );
        assert_eq!(
            parse(r#"{"cancel": true}"#).unwrap(),
            ScheduleWakeCall::Cancel
        );
        assert!(parse(r#"{"delay_seconds": 29, "reason": "too short"}"#).is_err());
        assert!(parse(r#"{"delay_seconds": 3601, "reason": "too long"}"#).is_err());
        assert!(parse(r#"{"delay_seconds": 60, "reason": "   "}"#).is_err());
        assert!(
            parse(&format!(
                r#"{{"delay_seconds": 60, "reason": "{}"}}"#,
                "x".repeat(MAX_WAKE_REASON_CHARS + 1)
            ))
            .is_err()
        );
        assert!(parse(r#"{"cancel": true, "delay_seconds": 60}"#).is_err());
        assert!(parse(r#"{"cancel": true, "reason": "nope"}"#).is_err());
    }
}
