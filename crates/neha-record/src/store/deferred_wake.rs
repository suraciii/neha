//! Durable one-shot deferred self-wake rows shared with Record backends.
//!
//! Each `(bot_id, chat_id, thread_key)` slot holds at most one deferred wake
//! state row. Firing transitions the row to [`DeferredWakeStatus::Fired`] and
//! increments `consecutive_wakes` so the shared 8-wake auto-wake budget
//! survives Space restarts until a human Message resets the scope.

use std::str::FromStr;

use neha::id::Id;
use neha::time::Timestamp;

use crate::store_error::StoreError;

/// Maximum consecutive automatic deferred wakes allowed between human Messages.
pub const MAX_DEFERRED_WAKES: u32 = 8;

/// Encodes `thread_id` into the non-null primary-key column `thread_key`.
#[must_use]
pub fn thread_key(thread_id: Option<Id>) -> String {
    thread_id.map(|id| id.to_string()).unwrap_or_default()
}

/// Lifecycle state of one deferred wake slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeferredWakeStatus {
    /// Armed and waiting for `due_at`.
    Pending,
    /// Already fired; kept with `due_at = None` solely to persist
    /// `consecutive_wakes` until a human Message resets the scope.
    Fired,
    /// Explicitly cancelled before firing; kept only when `consecutive_wakes`
    /// is non-zero, otherwise deleted.
    Cancelled,
}

impl DeferredWakeStatus {
    /// Stable lowercase database name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Fired => "fired",
            Self::Cancelled => "cancelled",
        }
    }
}

impl FromStr for DeferredWakeStatus {
    type Err = StoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "pending" => Ok(Self::Pending),
            "fired" => Ok(Self::Fired),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(StoreError::Corrupt(format!(
                "deferred wake status {other} is not pending, fired, or cancelled"
            ))),
        }
    }
}

/// One durable deferred wake slot decoded from either SQL backend.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeferredWakeRow {
    /// The Bot that will be woken.
    pub bot_id: Id,
    /// The Conversation (Chat, Group, or Board) the wake belongs to.
    pub chat_id: Id,
    /// The Thread inside `chat_id`, or `None` for a 1:1 Chat.
    pub thread_id: Option<Id>,
    /// The User whose Run scheduled the wake.
    pub acting_user_id: Id,
    /// The Run that called `schedule_wake`.
    pub origin_run_id: Id,
    /// The anchor Message of the scheduling Run (or synthetic Automation message).
    pub origin_message_id: Id,
    /// The originating Schedule Automation when derived from one.
    pub origin_automation_id: Option<Id>,
    /// Whether the scheduling Run carried owner-watched trust.
    pub origin_attended: bool,
    /// Whether the scheduling Run was externally tainted.
    pub externally_tainted: bool,
    /// Short, Vault-scrubbed reason shown to the User and delivered on wake.
    pub reason: String,
    /// When the wake is scheduled to fire (`None` once fired or cancelled).
    pub due_at: Option<Timestamp>,
    /// Number of automatic deferred wakes fired since the last human Message.
    pub consecutive_wakes: u32,
    /// Current lifecycle status.
    pub status: DeferredWakeStatus,
    /// When this wake was scheduled (microseconds UTC).
    pub created_at: Timestamp,
    /// When this row last changed (microseconds UTC).
    pub updated_at: Timestamp,
}
