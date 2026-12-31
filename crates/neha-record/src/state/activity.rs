//! Live execution-state projection for Threads and Tasks.
//!
//! `Task.state` records durable work intent (`in_progress`, `completed`, ...).
//! This module derives the orthogonal, non-persisted live execution state
//! (`waiting`, `running`, `failed`, or `idle`) from hot `State::runs`,
//! projected `ChatStatus`, and running `BackgroundProcess` counts so every
//! read surface (`group_read`, `space_read_board`, `task_list`, and
//! `space_attention_summary`) shares one authoritative rule.

use std::collections::{HashMap, HashSet};

use neha::entity_ref::sanitize_display_text;
use neha::id::Id;
use neha::record::{Author, RunStatus};
use serde::{Deserialize, Serialize};

use super::waits::{ActiveWait, WaitSlots};
use super::{ChatStatus, RunView, State, StateAccess, ThreadView};

/// Bounded character count for the latest reply preview attached to Thread and
/// Task summaries.
pub const MAX_LATEST_PREVIEW_CHARS: usize = 120;

/// Live execution state derived for a Thread at read time (never persisted).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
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

impl From<ActiveWait> for WaitingKind {
    fn from(wait: ActiveWait) -> Self {
        match wait {
            ActiveWait::Approval(_) => Self::Approval,
            ActiveWait::VaultRequest(_) => Self::Credential,
            ActiveWait::Question(_) => Self::Question,
            ActiveWait::Screen(_) => Self::Control,
        }
    }
}

/// Live Run signals aggregated for one Thread from hot `State::runs`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreadRunSignals {
    /// At least one non-quiet Run in this Thread is currently `Waiting`.
    pub waiting: bool,
    /// Highest-priority waiting kind observed across waiting Runs in this Thread.
    pub waiting_kind: Option<WaitingKind>,
    /// At least one non-quiet Run in this Thread is `Queued` or `Running`.
    pub running: bool,
}

impl ThreadRunSignals {
    fn observe(&mut self, run: &RunView) {
        if run.quiet {
            return;
        }
        match run.status {
            RunStatus::Waiting => {
                self.waiting = true;
                if let Some(kind) = run.active_wait().map(WaitingKind::from) {
                    self.waiting_kind = Some(match self.waiting_kind {
                        Some(existing) => existing.min(kind),
                        None => kind,
                    });
                }
            }
            RunStatus::Queued | RunStatus::Running => {
                self.running = true;
            }
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled => {}
        }
    }
}

/// Derives the single authoritative live execution state for one Thread.
///
/// Priority: `Waiting` > `Running` > `Failed` > `Idle`.
#[must_use]
pub fn derive_live_activity(
    signals: Option<ThreadRunSignals>,
    projected_status: ChatStatus,
    running_processes: usize,
    has_deferred_wake: bool,
) -> (LiveActivity, Option<WaitingKind>) {
    if let Some(signals) = signals
        && signals.waiting
    {
        return (LiveActivity::Waiting, signals.waiting_kind);
    }
    if projected_status == ChatStatus::Waiting {
        return (LiveActivity::Waiting, None);
    }
    if signals.is_some_and(|signals| signals.running)
        || running_processes > 0
        || has_deferred_wake
        || projected_status == ChatStatus::Working
    {
        return (LiveActivity::Running, None);
    }
    if projected_status == ChatStatus::Failed {
        return (LiveActivity::Failed, None);
    }
    (LiveActivity::Idle, None)
}

/// Returns `(author_kind, preview)` for a Thread's latest reply, or falls back
/// to the Root Message when `include_root_fallback` is true.
#[must_use]
pub fn latest_message_fields(
    thread: &ThreadView,
    include_root_fallback: bool,
) -> (Option<&'static str>, Option<String>) {
    let (author, raw_preview) = match &thread.latest {
        Some(reply) => (reply.author, reply.preview.as_str()),
        None if include_root_fallback => (thread.author, thread.preview.as_str()),
        None => return (None, None),
    };
    let author_kind = match author {
        Author::User(_) => "user",
        Author::Bot(_) => "bot",
    };
    let preview = sanitize_display_text(raw_preview, MAX_LATEST_PREVIEW_CHARS);
    (Some(author_kind), (!preview.is_empty()).then_some(preview))
}

impl State {
    /// Collects live Run signals for every active Thread in one Group or Board
    /// in a single scan over hot Runs.
    #[must_use]
    pub fn chat_thread_run_signals(&self, chat: Id) -> HashMap<Id, ThreadRunSignals> {
        let mut out: HashMap<Id, ThreadRunSignals> = HashMap::new();
        if !self.is_threaded_container(chat) {
            return out;
        }
        for run in self.runs.values() {
            if run.chat != chat || run.quiet || !run.status.is_active() {
                continue;
            }
            let thread = self.run_thread(run);
            out.entry(thread).or_default().observe(run);
        }
        out
    }

    /// Collects live Run signals for every active Thread across a set of Groups
    /// and Boards in a single scan over hot Runs.
    #[must_use]
    pub fn thread_run_signals_for_chats(
        &self,
        chats: &HashSet<Id>,
    ) -> HashMap<(Id, Id), ThreadRunSignals> {
        let mut out: HashMap<(Id, Id), ThreadRunSignals> = HashMap::new();
        if chats.is_empty() {
            return out;
        }
        for run in self.runs.values() {
            if !chats.contains(&run.chat) || run.quiet || !run.status.is_active() {
                continue;
            }
            if !self.is_threaded_container(run.chat) {
                continue;
            }
            let thread = self.run_thread(run);
            out.entry((run.chat, thread)).or_default().observe(run);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use neha::record::{ControlAnswer, RunOrigin, RunWaitReason};
    use neha::seq::Seq;

    use super::*;
    use crate::state::{GroupView, RunWaitView};

    fn base_run(chat: Id, message: Id, thread_id: Option<Id>, status: RunStatus) -> RunView {
        RunView {
            id: Id::new(),
            chat,
            bot: Id::new(),
            acting: Id::new(),
            command: Id::new(),
            settles_command: false,
            allow_silent: false,
            origin: RunOrigin::User,
            origin_attended: true,
            origin_automation: None,
            automation: None,
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: None,
            automation_manual: false,
            automation_instruction: None,
            session_time_zone: None,
            locale: None,
            budget_deadline: None,
            queued_at: None,
            message,
            thread_id,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            result: None,
            delivered: false,
            seq: Seq::from_i64(1).unwrap(),
            started: None,
            started_at: None,
            finished_at: None,
            status,
            reply: None,
            usage: None,
            usage_seq: Seq::from_i64(0).unwrap(),
            error: None,
            error_code: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            cwd_configured: false,
            once_grant: None,
            once_read_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            tainted: Some(false),
            external_taint: Some(false),
            waiting: None,
        }
    }

    #[test]
    fn live_activity_priority_prefers_waiting_then_running_then_failed_then_idle() {
        let waiting_and_running = ThreadRunSignals {
            waiting: true,
            waiting_kind: Some(WaitingKind::Approval),
            running: true,
        };
        assert_eq!(
            derive_live_activity(Some(waiting_and_running), ChatStatus::Working, 2, false),
            (LiveActivity::Waiting, Some(WaitingKind::Approval))
        );
        assert_eq!(
            derive_live_activity(None, ChatStatus::Waiting, 0, true),
            (LiveActivity::Waiting, None)
        );
        assert_eq!(
            derive_live_activity(None, ChatStatus::Idle, 1, false),
            (LiveActivity::Running, None)
        );
        assert_eq!(
            derive_live_activity(None, ChatStatus::Idle, 0, true),
            (LiveActivity::Running, None)
        );
        assert_eq!(
            derive_live_activity(None, ChatStatus::Failed, 1, false),
            (LiveActivity::Running, None)
        );
        assert_eq!(
            derive_live_activity(None, ChatStatus::Failed, 0, true),
            (LiveActivity::Running, None)
        );
        assert_eq!(
            derive_live_activity(
                Some(ThreadRunSignals {
                    waiting: false,
                    waiting_kind: None,
                    running: true,
                }),
                ChatStatus::Idle,
                0,
                false,
            ),
            (LiveActivity::Running, None)
        );
        assert_eq!(
            derive_live_activity(None, ChatStatus::Failed, 0, false),
            (LiveActivity::Failed, None)
        );
        assert_eq!(
            derive_live_activity(None, ChatStatus::Idle, 0, false),
            (LiveActivity::Idle, None)
        );
    }

    #[test]
    fn observe_respects_resumed_wait_slots_overlapping_screen_wait_quiet_and_root_runs() {
        let chat = Id::new();
        let root_a = Id::new();
        let root_b = Id::new();
        let root_c = Id::new();

        // Resumed Running run carrying a saved vault_request stays Running (not Waiting).
        let mut vault_resumed = base_run(chat, root_a, None, RunStatus::Running);
        vault_resumed.vault_request = Some(Id::new());
        let mut signals = ThreadRunSignals::default();
        signals.observe(&vault_resumed);
        assert_eq!(
            derive_live_activity(Some(signals), ChatStatus::Working, 0, false),
            (LiveActivity::Running, None)
        );

        // Resumed Running run carrying a declined ControlAnswer::NotNow stays Running.
        let mut declined_control = base_run(chat, root_a, Some(root_a), RunStatus::Running);
        declined_control.waiting = Some(RunWaitView {
            reason: RunWaitReason::ControlRequest,
            text: Some("take over".to_owned()),
            answer: Some(ControlAnswer::NotNow),
            request: None,
            computer: None,
        });
        let mut signals = ThreadRunSignals::default();
        signals.observe(&declined_control);
        assert_eq!(
            derive_live_activity(Some(signals), ChatStatus::Working, 0, false),
            (LiveActivity::Running, None)
        );

        // Waiting run with overlapping saved vault_request + active ScreenWait resolves to Control
        // via WaitSlots::active_wait.
        let mut overlap = base_run(chat, root_b, Some(root_b), RunStatus::Waiting);
        overlap.vault_request = Some(Id::new());
        overlap.waiting = Some(RunWaitView {
            reason: RunWaitReason::Control,
            text: None,
            answer: None,
            request: None,
            computer: None,
        });
        let mut signals = ThreadRunSignals::default();
        signals.observe(&overlap);
        assert_eq!(
            derive_live_activity(Some(signals), ChatStatus::Waiting, 0, false),
            (LiveActivity::Waiting, Some(WaitingKind::Control))
        );

        // Quiet runs are ignored; Waiting subagent + Running main run yields Waiting;
        // root-anchored runs (`thread_id: None`) map via `State::run_thread`.
        let mut state = State::default();
        state.groups.insert(
            chat,
            GroupView {
                id: chat,
                owner: Id::new(),
                name: "dev".to_owned(),
                description: None,
                created: neha::time::Timestamp::UNIX_EPOCH,
                members: Vec::new(),
                everyone: None,
                status: ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
                archived: false,
                has_archived_tasks: None,
                background: None,
                canvas: None,
                canvas_present: None,
                last_message_preview: None,
            },
        );
        let mut quiet = base_run(chat, root_c, None, RunStatus::Running);
        quiet.quiet = true;
        let main_running = base_run(chat, root_a, None, RunStatus::Running);
        let mut sub_waiting = base_run(chat, root_a, Some(root_a), RunStatus::Waiting);
        sub_waiting.subagent = Some(Id::new());
        sub_waiting.question = Some(Id::new());
        state.runs.insert(quiet.id, quiet);
        state.runs.insert(main_running.id, main_running);
        state.runs.insert(sub_waiting.id, sub_waiting);

        let by_thread = state.chat_thread_run_signals(chat);
        assert!(!by_thread.contains_key(&root_c), "quiet runs stay excluded");
        assert_eq!(
            derive_live_activity(
                by_thread.get(&root_a).copied(),
                ChatStatus::Working,
                0,
                false
            ),
            (LiveActivity::Waiting, Some(WaitingKind::Question))
        );
    }
}
