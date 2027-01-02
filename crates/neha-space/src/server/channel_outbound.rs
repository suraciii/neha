//! Outbound delivery for the WeChat (ClawBot) channel.
//!
//! One background task follows the Record after a cursor, exactly like Web
//! Push: it subscribes first, catches up through the store, then processes
//! contiguous batches. The delivery matrix decides whether a finished Run or a
//! waiting card reaches the phone: a Run this channel started always answers,
//! while desktop and Automation work reaches the phone only when it was long
//! and the desktop is away. A second heartbeat keeps WeChat's typing indicator
//! alive for the Runs this channel started; it lives in the parent loop so an
//! aborted task cannot leave a detached typer behind.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::record::{
    ACTION_CARD_KIND, APP_CARD_KIND, ActionCardInput, ActionTarget, ApprovalReason,
    ApprovalRequested, Author, AutomationTrigger, Caution, Event, EventKind, INVITATION_CARD_KIND,
    InvitationCardReference, MAX_MESSAGE_FILES, MessageAdded, NotificationScope, PAGE_CARD_KIND,
    PageCardReference, QuestionRequested, RunFinished, RunOrigin, RunStatus, RunWaitReason,
    RunWaiting, SKILL_SAVE_CARD_KIND, SkillLibrary, SkillSaveCardReference, SkillSaveCardState,
    SkillSaveReason, TaskState, TaskStateChanged, VIEW_CARD_KIND, VaultRequested, ViewCardInput,
    WIDGET_CARD_KIND, WidgetCardInput,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_channel::telegram::{InlineButton, InlineKeyboard};
use neha_channel::{ChannelError, ChannelKind, MediaKind, OutboundMedia};
use tokio::task::JoinHandle;

use super::SpaceServer;
use crate::assist_llm::{AssistKind, AssistPrompt};
use crate::channel::batch::{
    TerminalBatch, WAITING_ESCALATION_WINDOW_US, WaitingBatch, control_request_tag, question_tag,
    skill_draft_tag, vault_tag,
};
use crate::channel::copy::{self, ChannelLocale};
use crate::channel::service::{ChannelConnection, ChannelStatus, SyncMode};
use crate::channel::{
    DeliveredCard, DeliveredCardKind, LONG_RUN_US, PROACTIVE_WINDOW_US, TELEGRAM_TYPING_INTERVAL,
    TYPING_INTERVAL, now_micros,
};
use crate::channel::{one_line, short_field, truncate_chars};
use crate::error::ApiError;
use crate::presence::NoticeKind;
use crate::record_follower::{FollowerInput, FollowerMode, RecordFollower, RecordFollowerSink};
use neha_blob::blobs::BlobStream;
use neha_record::state::waits::{ActiveWait, WaitSlots};
use neha_record::state::{ContainerKind, FileView, MessageView, RunView, State, StateAccess};

mod delivery;
mod keepalive;
mod media;
mod outbound;
mod run_result;
mod terminal;
#[cfg(test)]
mod tests;
mod waiting;

pub use self::outbound::spawn;
#[cfg(feature = "test-support")]
pub use self::waiting::{deliver_waiting_for_test, finished_run_for_test};

pub(crate) use self::keepalive::trigger_typing;
#[cfg(test)]
pub(crate) use self::keepalive::typing_ready;
pub(crate) use self::outbound::send_text;
pub(crate) use self::waiting::{container_source, control_request_wait_pending};

use self::delivery::{
    BatchCard, Delivery, DeliveryInput, DeliveryKind, WaitingCard, batch_waiting_text_for,
    delivery_decision, lasting_scope_display_for, lasting_scope_display_for_view,
    outgoing_draft_text_for, truncate_summary, typing_due, waiting_text_for,
};
use self::keepalive::{TypingState, keepalive_tick, typing_tick};
use self::media::{
    AppCardSummary, FinishedRunCards, FinishedTaskStatusCard, action_delivery_text_for,
    deep_link_origin, deliver_file, deliver_invitation, deliver_page, finished_run_cards,
    skip_reason, view_card_is_interactive,
};
use self::outbound::{send_telegram_card_inner, send_text_inner};
#[cfg(feature = "test-support")]
use self::run_result::finished_run;
use self::run_result::{
    FinishedRunPage, ResultDelivery, bot_display_name, cross_bot_prefix, current_connection,
    deliver_run_finished, result_connection,
};
use self::terminal::{
    TerminalEntry, deliver_terminal_connection_waited, enqueue_terminal, flush_terminal,
};
use self::waiting::{
    WaitingEntry, deliver_waiting_connection_waited, enqueue_pending_cards, enqueue_waiting,
    flush_escalating, flush_waiting, is_pending_skill_save_event,
};

/// The largest File body one WeChat channel message carries.
const MAX_MEDIA_BYTES: u64 = 32 * 1024 * 1024;
/// The largest File body one Telegram Bot API upload carries.
const MAX_TELEGRAM_MEDIA_BYTES: u64 = 50 * 1024 * 1024;

/// The longest approval summary a channel card carries.
const SUMMARY_TEXT_LIMIT: usize = 500;

/// The longest summary or question text one merged batch line carries.
const BATCH_SUMMARY_LIMIT: usize = 80;

/// The longest tool name one merged batch line carries.
const BATCH_TOOL_LIMIT: usize = 40;

/// The most blocking cards one merged WeChat message lists.
const MAX_MERGED_WAITING_CARDS: usize = 8;

/// The longest Board Task title a channel message carries.
const TASK_TITLE_LIMIT: usize = 60;

/// The longest Board Task failure reason a channel message carries.
const TASK_REASON_LIMIT: usize = 120;

/// The longest generated terminal summary accepted from the assist Model.
const TERMINAL_SUMMARY_LIMIT: usize = 500;

/// The longest deterministic terminal fallback before send_text paginates.
const TERMINAL_FALLBACK_LIMIT: usize = 3500;

/// The most Task results one assist summary may describe.
const MAX_TERMINAL_ASSIST_TASKS: usize = 20;

/// The largest Task summary input one assist call may receive.
const MAX_TERMINAL_ASSIST_BYTES: usize = 8 * 1024;

/// The longest Page title a channel message carries.
const PAGE_TITLE_LIMIT: usize = 60;

/// The longest HTML-derived Page summary a channel fallback carries.
const PAGE_SUMMARY_LIMIT: usize = 80;

/// The largest Page preview image the channel sends.
const PAGE_PREVIEW_LIMIT: u64 = 2 * 1024 * 1024;

/// How often the outbound loop flushes due batches.
const BATCH_TICK: Duration = Duration::from_millis(500);

/// The name of the channel outbound follower's persisted cursor in `meta`.
pub(crate) const FOLLOWER_NAME: &str = "channel_outbound";

/// How long a stopping Space keeps flushing buffered cards.
///
/// The budget covers one `assist_llm` terminal summary ([`ASSIST_TIMEOUT`],
/// 4 s) plus a channel send attempt, so shutdown never cancels a flush while
/// its summary is still running and drops the buffered cards.
pub(crate) const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(6);

const _: () =
    assert!(SHUTDOWN_FLUSH_TIMEOUT.as_secs() >= crate::assist_llm::ASSIST_TIMEOUT.as_secs() + 2);

/// How long a stopping Space waits for both outbound followers to flush before
/// aborting their tasks.
pub(crate) const OUTBOUND_FLUSH_WAIT: Duration = Duration::from_secs(7);

/// The most outbound delivery tasks one loop keeps in flight at once.
const MAX_IN_FLIGHT_DELIVERIES: usize = 64;

/// Owns the outbound loop's delivery tasks and the shutdown signal that can
/// interrupt backpressure.
struct DeliveryPool {
    set: tokio::task::JoinSet<()>,
    stopping: tokio::sync::broadcast::Receiver<()>,
    stopped: bool,
}

impl DeliveryPool {
    fn new(stopping: tokio::sync::broadcast::Receiver<()>) -> Self {
        Self {
            set: tokio::task::JoinSet::new(),
            stopping,
            stopped: false,
        }
    }

    /// Reaps every completed task handle so finished work never holds a slot.
    fn reap_completed(&mut self) {
        while self.set.try_join_next().is_some() {}
    }

    /// Spawns one delivery unless the loop stopped, waiting for a slot within
    /// the bound while remaining interruptible by the shutdown signal.
    async fn spawn<F>(&mut self, task: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        self.reap_completed();
        if self.stopped {
            return;
        }
        if self.set.len() >= MAX_IN_FLIGHT_DELIVERIES {
            tokio::select! {
                biased;
                _ = self.stopping.recv() => {
                    self.stopped = true;
                    return;
                }
                _ = self.set.join_next() => {}
            }
        }
        self.set.spawn(task);
    }

    fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    async fn join_next(&mut self) -> Option<Result<(), tokio::task::JoinError>> {
        self.set.join_next().await
    }

    fn abort_all(&mut self) {
        self.set.abort_all();
    }

    async fn drain(&mut self) {
        while self.set.join_next().await.is_some() {}
    }
}

/// How often the outbound loop checks the 24-hour window.
const KEEPALIVE_TICK: Duration = Duration::from_secs(60);

/// How long before the 24-hour window closes a reminder may start.
const KEEPALIVE_REMIND_MIN_US: i64 = 90 * 60 * 1_000_000;

/// How long before the window closes a reminder stops being due.
const KEEPALIVE_REMIND_MAX_US: i64 = 150 * 60 * 1_000_000;

/// The one calm reminder a nearly expired 24-hour window sends (Chinese default,
/// retained for tests).
#[cfg(test)]
pub(crate) const KEEPALIVE_TEXT: &str =
    "微信主动推送窗口约 2 小时后到期；回复任意消息即可再延长 24 小时。";
