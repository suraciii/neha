//! Read-time hydration and refresh vocabulary for Task Status Cards.
//!
//! These types overlay live Task/Thread state onto persisted `task_ref`,
//! `task_list`, and `task_detail` Cards. They are never written to the events
//! table; `MessageView.task_status` and the read-only `task_status_refresh`
//! command carry them to clients.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;
use crate::record::TaskState;
use crate::time::Timestamp;

/// The most Task targets one `task_status_refresh` call accepts.
pub const MAX_TASK_STATUS_REFRESH_TARGETS: usize = 40;

/// Live execution state derived for a Thread at read time (never persisted).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum LiveActivity {
    /// A waiting Run needs human input (Approval, Question, Credential, or Control).
    Waiting,
    /// An active Run or running Background process is advancing this Thread.
    Running,
    /// Not waiting or running, and the Thread's latest top-level Run failed.
    Failed,
    /// No waiting request, no active Run, no running Background process, and no failed latest Run.
    Idle,
}

/// Which kind of human input a `Waiting` Thread is blocked on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum WaitingKind {
    /// Waiting on a tool/action Approval.
    Approval,
    /// Waiting on a Vault Credential request.
    Credential,
    /// Waiting on a Bot Question.
    Question,
    /// Waiting on Screen control / takeover.
    Control,
}

/// What kind of target a Task Status Card entry names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum TaskStatusTargetKind {
    /// A tracked Task.
    Task,
    /// A plain Thread without a bound Task.
    Thread,
}

/// One Thread target of `task_status_refresh`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct TaskStatusThreadTarget {
    /// The Group or Board holding the Thread.
    pub group: Id,
    /// The target Thread.
    pub thread: Id,
}

/// The authoritative read-time projection of one Task Status Card entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct TaskStatusEntryHydration {
    /// Target kind: `"task"` or `"thread"`.
    pub kind: TaskStatusTargetKind,
    /// The Task identifier when `kind == Task`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task: Option<Id>,
    /// The Group or Board identifier.
    pub group: Id,
    /// The target Thread identifier.
    pub thread: Id,
    /// The live authoritative title (Task title falling back to Thread preview).
    pub title: String,
    /// The readable Group or Board name for cross-container disambiguation.
    pub group_name: String,
    /// How many assignable Bots the Group or Board has.
    pub group_bot_count: u32,
    /// The live Task state; absent for a plain Thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub state: Option<TaskState>,
    /// The live execution state.
    pub activity: LiveActivity,
    /// The pending native wait summary when `activity == Waiting`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub active_wait: Option<TaskStatusWaitPointer>,
    /// The latest activity time in Unix microseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_activity: Option<Timestamp>,
    /// The authoritative Task state reason, sanitized to at most 80 chars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub state_reason: Option<String>,
    /// The first unfinished prerequisite title, only while `state == Waiting`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub waiting_on_title: Option<String>,
    /// The number of unfinished prerequisites, only while `state == Waiting`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub waiting_on_count: Option<u32>,
    /// The current assignee Bot id (`claimed_by.or(assignee)`), absent on terminal states.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assignee_id: Option<Id>,
    /// The assignee's readable name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assignee_name: Option<String>,
    /// Whether a plain Thread has no Bot reply yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub no_replies_yet: Option<bool>,
    /// Whether the Task is archived; absent while active.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub archived: bool,
    /// When the earliest pending deferred wake fires, when one is scheduled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_wake_at: Option<Timestamp>,
    /// Whether an unresolved soft summon (`ping_user`) targets the viewer for this Task or Thread.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub has_active_summon: bool,
}

/// An anchor to the highest-priority pending native wait Card in a Thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct TaskStatusWaitPointer {
    /// The wait Card's identity for `ThreadView.focusWait`.
    pub id: Id,
    /// The wait Card kind.
    pub kind: WaitingKind,
    /// A very short human summary (at most 80 chars).
    pub summary: String,
}

/// The read-time hydration attached to one Message carrying a Task Status Card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct TaskStatusHydration {
    /// Live entries matching the readable Card entries.
    pub items: Vec<TaskStatusEntryHydration>,
    /// True when every `task_list` entry was pruned for lack of permission.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub hidden: bool,
}

/// The answer of `task_status_refresh`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct TaskStatusRefreshResult {
    /// The readable hydrated entries, in request order.
    pub items: Vec<TaskStatusEntryHydration>,
}
