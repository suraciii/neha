//! Soft-summon events: a Bot asks named Users to decide, advise, supply
//! material, or review, and a User dismisses an active request.
//!
//! A summon is presentation state attached to a final Bot Message; it never
//! changes access or execution authority, so readers that predate the event
//! skip it and keep reading.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;

use super::super::EventDataError;

/// The longest summon reason or blocked-task reason carried on an event, in
/// characters.
pub const MAX_SUMMON_REASON_CHARS: usize = 80;

/// The largest number of explicit target Users or blocked Tasks one summon
/// names.
pub const MAX_SUMMON_TARGETS: usize = 64;

/// What a soft summon asks of its target Users.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum SummonKind {
    /// The User makes a decision.
    Decision,
    /// The User shares an opinion.
    Advice,
    /// The User supplies non-secret material.
    Material,
    /// The User reviews or accepts the result.
    Review,
}

impl SummonKind {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Advice => "advice",
            Self::Material => "material",
            Self::Review => "review",
        }
    }
}

/// The data of `neha.summon.added`.
///
/// The summon is attached to the final Bot Message `message` and the Run that
/// wrote it. `kind` is absent for a Task blocked without a `ping_user` call;
/// `tasks` names the Tasks the same turn blocked so clients merge the two
/// requests into one item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SummonAdded {
    /// The summon identifier.
    pub summon: Id,
    /// The final Bot Message the summon is attached to.
    pub message: Id,
    /// The Chat, Group, or Board holding the Message.
    pub chat: Id,
    /// The Thread holding the Message, when it is in a Thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<Id>,
    /// The Bot that asked.
    pub bot: Id,
    /// The Run that wrote the Message.
    pub run: Id,
    /// The User the Run acts for.
    pub acting: Id,
    /// What the Bot asks, absent when only a blocked Task summoned the User.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SummonKind>,
    /// A short reason shown in the app, never in an OS notification.
    pub reason: String,
    /// Explicit target Users; empty targets the blocked Task owners, or the
    /// acting User when there is no blocked Task.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<Id>,
    /// Tasks blocked by the same turn, merged with this summon.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<Id>,
}

impl SummonAdded {
    /// Checks the summon payload's bounds.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_summon_reason(&self.reason)?;
        validate_summon_ids(&self.users, "users")?;
        validate_summon_ids(&self.tasks, "tasks")?;
        Ok(())
    }
}

/// The data of `neha.summon.dismissed`.
///
/// `summon` names either a `SummonAdded` summon or an unbound blocked Task
/// that has no summon; a User dismisses a request only for themselves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SummonDismissed {
    /// The summon or blocked Task identifier.
    pub summon: Id,
    /// The User dismissing it.
    pub user: Id,
    /// The Chat, Group, or Board holding the request.
    pub chat: Id,
}

impl SummonDismissed {
    /// Checks the dismissal payload's shape.
    pub fn validate(&self) -> Result<(), EventDataError> {
        Ok(())
    }
}

/// Checks one summon reason: non-blank, bounded, and free of control
/// characters.
pub fn validate_summon_reason(reason: &str) -> Result<(), EventDataError> {
    if reason.trim().is_empty()
        || reason.chars().count() > MAX_SUMMON_REASON_CHARS
        || reason.chars().any(char::is_control)
    {
        return Err(EventDataError::Data(format!(
            "a summon reason must be 1 to {MAX_SUMMON_REASON_CHARS} characters without control characters"
        )));
    }
    Ok(())
}

fn validate_summon_ids(ids: &[Id], field: &str) -> Result<(), EventDataError> {
    if ids.len() > MAX_SUMMON_TARGETS {
        return Err(EventDataError::Data(format!(
            "a summon names at most {MAX_SUMMON_TARGETS} {field}"
        )));
    }
    let mut seen = std::collections::HashSet::with_capacity(ids.len());
    for id in ids {
        if !seen.insert(*id) {
            return Err(EventDataError::Data(format!(
                "a summon cannot name the same target twice in {field}"
            )));
        }
    }
    Ok(())
}
