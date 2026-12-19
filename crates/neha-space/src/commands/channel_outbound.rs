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
    ACTION_CARD_KIND, ActionCardInput, ActionTarget, ApprovalReason, ApprovalRequested,
    ApprovalScope, Author, BoardOpen, Caution, Event, EventKind, GroupOpen, INVITATION_CARD_KIND,
    InvitationCardReference, NotificationScope, PAGE_CARD_KIND, PageCardReference, PluginsTab,
    QuestionRequested, RunFinished, RunOrigin, RunStatus, RunWaitReason, RunWaiting,
    SettingsSection, StandingTrigger, TaskState, TaskStateChanged, VaultRequested,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_channel::{ChannelError, MediaKind, OutboundMedia};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::task::JoinHandle;

use crate::assist_llm::{AssistKind, AssistPrompt};
use crate::blobs::BlobStream;
use crate::channel::batch::{TerminalBatch, WaitingBatch, question_tag};
use crate::channel::service::{ChannelConnection, ChannelStatus, SyncMode};
use crate::channel::{
    DeliveredCard, DeliveredCardKind, LONG_RUN_US, PROACTIVE_WINDOW_US, TYPING_INTERVAL, now_micros,
};
use crate::error::ApiError;
use crate::presence::NoticeKind;
use crate::server::SpaceServer;
use crate::state::waits::{ActiveWait, WaitSlots};
use crate::state::{ContainerKind, FileView, MessageView, RunView, State, StateAccess};

/// The largest File body one channel message carries.
const MAX_MEDIA_BYTES: u64 = 32 * 1024 * 1024;
/// The longest failure excerpt a channel message carries.
const ERROR_TEXT_LIMIT: usize = 500;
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
/// How long a stopping Space keeps flushing buffered cards.
const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
/// How often the outbound loop checks the 24-hour window.
const KEEPALIVE_TICK: Duration = Duration::from_secs(60);
/// How long before the 24-hour window closes a reminder may start.
const KEEPALIVE_REMIND_MIN_US: i64 = 90 * 60 * 1_000_000;
/// How long before the window closes a reminder stops being due.
const KEEPALIVE_REMIND_MAX_US: i64 = 150 * 60 * 1_000_000;
/// The one calm reminder a nearly expired 24-hour window sends.
pub(crate) const KEEPALIVE_TEXT: &str =
    "微信主动推送窗口约 2 小时后到期；回复任意消息即可再延长 24 小时。";
/// The static prompt prefix for a merged Board Task result summary.
const TERMINAL_ASSIST_SYSTEM: &str =
    "用中文 1-2 句人话汇报这些看板任务结果，无 Markdown、无内部黑话、不编造。";

/// Begins following the Record after `cursor` and delivering channel notices.
///
/// `cursor` is the last sequence the caller counted before starting work the
/// task must see. The task subscribes first, then catches up through the
/// store, because an event recorded between the capture and the subscription
/// is in neither the channel nor before the cursor.
pub fn spawn(server: Arc<SpaceServer>, mut cursor: Seq) -> JoinHandle<()> {
    // A deployment that disabled the channel follows nothing. The task still
    // exists so its owner can track and stop it, but it ends at once: no
    // catch-up, no delivery, and no typing heartbeat.
    if !crate::channel::enabled_from_env() {
        return tokio::spawn(async {});
    }
    server.begin_outbound_flush();
    tokio::spawn(async move {
        let _flush_guard = OutboundFlushGuard(Arc::clone(&server));
        let mut receiver = server.events.subscribe();
        let mut channel_stopping = server.subscribe_channel_stopping();
        let mut outbound = OutboundState::default();
        catch_up(&server, &mut cursor, &mut outbound).await;
        let mut typing = TypingState::default();
        let mut heartbeat = tokio::time::interval(TYPING_INTERVAL);
        let mut batch_tick = tokio::time::interval(BATCH_TICK);
        let mut keepalive_interval = tokio::time::interval(KEEPALIVE_TICK);
        loop {
            tokio::select! {
                received = receiver.recv() => match received {
                    Ok(event) => {
                        if event.seq <= cursor {
                            continue;
                        }
                        // Publishers append and then broadcast independently, so a
                        // later sequence may arrive first. Drain the ordered record
                        // instead of advancing the cursor over the missing event.
                        if cursor.next() != Some(event.seq) {
                            catch_up(&server, &mut cursor, &mut outbound).await;
                            continue;
                        }
                        let mut batch = vec![event];
                        let mut recover = false;
                        while batch.len() < 256 {
                            match receiver.try_recv() {
                                Ok(next) if next.seq <= cursor => {}
                                Ok(next) => {
                                    if batch.last().and_then(|last| last.seq.next())
                                        == Some(next.seq)
                                    {
                                        batch.push(next);
                                    } else {
                                        // This buffered event stays in the record;
                                        // catch-up reads it after the contiguous batch.
                                        recover = true;
                                        break;
                                    }
                                }
                                Err(TryRecvError::Lagged(_)) => {
                                    recover = true;
                                    break;
                                }
                                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                            }
                        }
                        process_batch(&server, batch, &mut cursor, &mut outbound).await;
                        if recover {
                            catch_up(&server, &mut cursor, &mut outbound).await;
                        }
                    }
                    Err(RecvError::Lagged(_)) => catch_up(&server, &mut cursor, &mut outbound).await,
                    Err(RecvError::Closed) => break,
                },
                _ = heartbeat.tick() => typing_tick(&server, &mut typing).await,
                _ = batch_tick.tick() => {
                    let now = now_micros();
                    flush_waiting(&server, &mut outbound.waiting, now).await;
                    flush_terminal(&server, &mut outbound.terminal, now).await;
                }
                _ = keepalive_interval.tick() => {
                    keepalive_tick(&server, &outbound.keepalive, now_micros()).await;
                }
                _ = channel_stopping.recv() => {
                    // The Space is closing: flush the buffered cards once
                    // within a short budget before the task is torn down.
                    let _ = tokio::time::timeout(
                        SHUTDOWN_FLUSH_TIMEOUT,
                        flush_on_shutdown(&server, &mut outbound),
                    )
                    .await;
                    break;
                }
            }
        }
    })
}

/// Marks the outbound loop drained when it ends for any reason.
struct OutboundFlushGuard(Arc<SpaceServer>);

impl Drop for OutboundFlushGuard {
    fn drop(&mut self) {
        self.0.mark_outbound_flushed();
    }
}

/// Flushes every buffered waiting and terminal card while the Space stops.
async fn flush_on_shutdown(server: &Arc<SpaceServer>, outbound: &mut OutboundState) {
    let now = now_micros();
    for (connection_id, entries) in outbound.waiting.drain_all() {
        deliver_waiting_connection_waited(server, connection_id, entries, now).await;
    }
    for (connection_id, entries) in outbound.terminal.drain_all() {
        deliver_terminal_connection_waited(server, connection_id, entries, now).await;
    }
}

/// The buffered work one outbound task keeps across events.
#[derive(Default)]
struct OutboundState {
    waiting: WaitingBatch<WaitingEntry>,
    terminal: TerminalBatch<TerminalEntry>,
    /// The `last_inbound_at` window each connection was last reminded in.
    keepalive: Arc<std::sync::Mutex<HashMap<Id, i64>>>,
}

async fn process_batch(
    server: &Arc<SpaceServer>,
    events: Vec<Event>,
    cursor: &mut Seq,
    outbound: &mut OutboundState,
) {
    let Some(last) = events.last().map(|event| event.seq) else {
        return;
    };
    if last <= *cursor {
        return;
    }
    *cursor = last;
    for event in &events {
        deliver_event(server, event, outbound).await;
    }
}

async fn catch_up(server: &Arc<SpaceServer>, cursor: &mut Seq, outbound: &mut OutboundState) {
    let reader = server.store.reader();
    loop {
        let before = *cursor;
        let page = match reader.events_from(before, 256).await {
            Ok(page) => page,
            Err(crate::store::StoreError::CursorExpired { floor_seq, .. }) => {
                if floor_seq <= before {
                    return;
                }
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.cursor_expired",
                    cursor = before.as_i64(),
                    floor_seq = floor_seq.as_i64(),
                    "channel outbound follower cursor fell behind pruned events floor; advancing to floor_seq"
                );
                *cursor = floor_seq;
                continue;
            }
            Err(_) => return,
        };
        if !page.events.is_empty() {
            process_batch(server, page.events, cursor, outbound).await;
        }
        if page.next <= before {
            return;
        }
        *cursor = page.next;
    }
}

async fn deliver_event(server: &Arc<SpaceServer>, event: &Event, outbound: &mut OutboundState) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    // A Space without a channel binding has nothing to deliver; skip the
    // projection reads for its whole event stream.
    if server.channels.connections().is_empty() {
        return;
    }
    match event.kind {
        EventKind::RunFinished => deliver_run_finished(server, event).await,
        EventKind::ApprovalRequested
        | EventKind::QuestionRequested
        | EventKind::VaultRequested
        | EventKind::RunWaiting => {
            let now = now_micros();
            flush_waiting(server, &mut outbound.waiting, now).await;
            enqueue_waiting(server, event, &mut outbound.waiting).await;
        }
        EventKind::TaskStateChanged => {
            let now = now_micros();
            flush_terminal(server, &mut outbound.terminal, now).await;
            enqueue_terminal(server, event, &mut outbound.terminal).await;
        }
        // Bot progress, tool calls, and reasoning never reach the phone.
        _ => {}
    }
}

/// Sends one text reply, paginated to the channel's limit.
///
/// A stale token retires the connection so the User scans again; a rate limit
/// and every other failure stay retryable. The token itself never enters a log
/// or an error message.
pub(crate) async fn send_text(
    server: &std::sync::Arc<SpaceServer>,
    connection: &crate::channel::service::ChannelConnection,
    text: &str,
) -> Result<(), ApiError> {
    let _send = server.channels.lock_send(connection.id).await;
    send_text_inner(server, connection, text).await
}

/// Sends one text reply while the caller already holds the connection's send
/// guard, so a multi-part result stays in order.
async fn send_text_inner(
    server: &std::sync::Arc<SpaceServer>,
    connection: &crate::channel::service::ChannelConnection,
    text: &str,
) -> Result<(), ApiError> {
    if !server.channels.enabled() {
        return Err(ApiError::unavailable(
            "this deployment disabled the WeChat channel",
        ));
    }
    if matches!(
        connection.status,
        ChannelStatus::ReauthRequired | ChannelStatus::Disabled
    ) {
        return Err(ApiError::forbidden(
            "the WeChat login expired; scan the QR code again",
        ));
    }
    if connection
        .token
        .as_deref()
        .is_none_or(|token| token.trim().is_empty())
    {
        return Err(ApiError::unavailable(
            "the WeChat connection has no usable bot token",
        ));
    }
    if connection.last_context_token.trim().is_empty() {
        return Err(ApiError::unavailable(
            "the WeChat connection has no context token to answer with",
        ));
    }
    let client = server
        .channels
        .client(connection)
        .map_err(|_| ApiError::unavailable("the WeChat channel client is unavailable"))?;
    for page in neha_channel::format::paginate(text) {
        match client
            .send_text(
                &connection.external_user_id,
                &connection.last_context_token,
                &page,
            )
            .await
        {
            Ok(()) => {}
            Err(ChannelError::StaleToken) => {
                server
                    .channels
                    .mark_reauthorization(connection.id, connection.token_generation, "stale token")
                    .await;
                return Err(ApiError::forbidden(
                    "the WeChat login expired; scan the QR code again",
                ));
            }
            Err(ChannelError::RateLimited) => {
                // Pause the whole connection, not only this notice: the
                // manager's next poll also backs off instead of hammering.
                let until = crate::channel::now_micros()
                    .saturating_add(crate::channel::RATE_LIMIT_PAUSE_US);
                server
                    .channels
                    .mark_paused(
                        connection.id,
                        connection.token_generation,
                        "rate limited",
                        until,
                    )
                    .await;
                return Err(ApiError::unavailable(
                    "WeChat is rate limiting proactive messages",
                ));
            }
            Err(_) => {
                return Err(ApiError::unavailable(
                    "WeChat did not accept the channel message",
                ));
            }
        }
    }
    Ok(())
}

/// The kind of outbound notice one Record event asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeliveryKind {
    /// A finished Run's result; a long desktop Run or any Automation result
    /// reaches the phone.
    Result {
        /// The Run took longer than two minutes.
        long_run: bool,
        /// Standing Work or Automation started the Run.
        automation: bool,
    },
    /// A card that waits for the User's answer.
    Waiting,
}

/// What the delivery matrix decides for one notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// Answer the conversation that started the Run with the live token.
    Origin,
    /// Proactive delivery admitted by the smart rules.
    Proactive,
    /// Nothing is sent.
    Skip,
}

/// Every input the delivery matrix reads.
///
/// The pure function keeps the matrix testable: the caller computes each field
/// from the connection, the live state, presence, and the store.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DeliveryInput {
    /// The Run was started by this channel.
    pub origin: bool,
    /// The notice kind and the result's duration.
    pub kind: DeliveryKind,
    /// A live desktop lease covers the notice.
    pub suppressed: bool,
    /// The User muted this Bot or the Space.
    pub muted: bool,
    /// The connection's sync mode.
    pub mode: SyncMode,
    /// The connection may deliver a proactive message.
    pub window_open: bool,
    /// The connection is polling.
    pub active: bool,
}

/// Decides whether one notice reaches the phone.
///
/// A Run this channel started always answers. A desktop or Automation notice
/// needs the smart mode, polling, an open 24-hour window, no presence lease,
/// and no mute. A desktop result also needs a Run longer than two minutes; an
/// Automation or Standing Work result is pushed however short it ran, because
/// the User was not at the desk when it started. A waiting card needs no
/// duration: the User must answer it.
pub(crate) fn delivery_decision(input: DeliveryInput) -> Delivery {
    if input.origin {
        return Delivery::Origin;
    }
    if !input.active || input.mode == SyncMode::WechatOnly {
        return Delivery::Skip;
    }
    if input.suppressed || input.muted || !input.window_open {
        return Delivery::Skip;
    }
    match input.kind {
        DeliveryKind::Waiting => Delivery::Proactive,
        DeliveryKind::Result { long_run: true, .. } => Delivery::Proactive,
        DeliveryKind::Result {
            long_run: false,
            automation: true,
        } => Delivery::Proactive,
        DeliveryKind::Result { .. } => Delivery::Skip,
    }
}

/// Returns whether a Run should report the typing indicator now.
///
/// Only a working Run this channel started types; a finished or waiting Run
/// stops. `origin` is the connection the Run came from, when it came from one.
pub(crate) fn typing_due(status: RunStatus, origin: Option<Id>) -> Option<Id> {
    (status == RunStatus::Running).then_some(origin).flatten()
}

/// One card that asks the User to answer from the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WaitingCard {
    /// An action waits for allow or deny.
    Approval {
        /// The source label inside `[...]`: the Bot's name in a Chat, or
        /// `Board · Task` / `Group · topic` in a shared container.
        source: String,
        /// The card's short number, such as `#A2`.
        tag: String,
        /// The tool that asks.
        tool: String,
        /// The short text the User reads.
        summary: String,
        /// The directory the Run works in, when it named one.
        cwd: Option<String>,
        /// The risks the User reads before allowing the action.
        cautions: Vec<Caution>,
        /// What a lasting allow would cover, worded for the User, when the
        /// current approval supports one.
        lasting_scope: Option<String>,
        /// How many Approvals this Chat waits on at delivery time.
        pending: usize,
        /// Exactly one item of any kind waits in this Chat.
        single: bool,
        /// The reply comes from a connection whose target Bot changed.
        cross_bot: bool,
        /// The card lives in a shared Group or Board, so every reply must name
        /// its tag and a lasting answer is never offered.
        shared: bool,
    },
    /// A Question with its optional numbered choices and supporting detail.
    Question {
        /// The source label shown before the title when the card is tagged.
        source: String,
        /// The deterministic `#Q<8hex>` tag; absent on an untagged Chat card.
        tag: Option<String>,
        text: String,
        options: Vec<String>,
        detail: Option<String>,
    },
    /// A credential request; the User answers in the Neha client.
    Credential { label: String, purpose: String },
    /// The Bot asks the User to take the screen.
    Takeover { text: String },
}

/// Renders one waiting card as the plain text WeChat shows.
pub(crate) fn waiting_text(card: &WaitingCard) -> String {
    match card {
        WaitingCard::Approval {
            source,
            tag,
            tool,
            summary,
            cwd,
            cautions,
            lasting_scope,
            pending,
            single,
            cross_bot,
            shared,
        } => {
            let mut out = format!("[{source}] 审批请求 ({tag})");
            if !tool.trim().is_empty() {
                out.push_str(&format!("\n工具：{}", tool.trim()));
            }
            if !summary.trim().is_empty() {
                out.push_str(&format!("\n内容：{}", summary.trim()));
            }
            if let Some(cwd) = cwd.as_deref().map(str::trim).filter(|cwd| !cwd.is_empty()) {
                out.push_str(&format!("\n运行于 {cwd}"));
            }
            if !cautions.is_empty() {
                let labels = cautions
                    .iter()
                    .map(|caution| caution_text(*caution))
                    .collect::<Vec<_>>()
                    .join("；");
                out.push_str(&format!("\n注意：{labels}"));
            }
            if *shared {
                // A Group or Board card never invites a bare number or a
                // Chat-wide allow-all, and never offers a lasting rule.
                out.push_str(&format!(
                    "\n请带编号回复：1 {tag} 允许一次、0 {tag} 拒绝；用 /status 查看全部待处理。"
                ));
            } else if *cross_bot || !*single {
                // A bare number or 全部允许 would be read against the current
                // target Bot, not this card's Bot; the tag is the only safe
                // address. A mixed waiting set is the same: do not let a bare
                // number answer a Question while this Approval waits.
                let lasting = lasting_scope
                    .as_deref()
                    .map(|scope| format!("、2 {tag} 总是允许（涵盖：{scope}）"))
                    .unwrap_or_default();
                if *cross_bot {
                    out.push_str(&format!(
                        "\n这张卡来自另一个 Bot，请带编号回复：1 {tag} 允许一次{lasting}、0 {tag} 拒绝。不要使用 全部允许。"
                    ));
                } else if *pending > 1 {
                    out.push_str(&format!(
                        "\n本 Chat 有 {pending} 条待批操作。请带编号回复：1 {tag} 允许一次{lasting}、0 {tag} 拒绝；或回复 全部允许 一次性允许全部。"
                    ));
                } else {
                    out.push_str(&format!(
                        "\n本 Chat 还有其它待处理事项。请带编号回复：1 {tag} 允许一次{lasting}、0 {tag} 拒绝；用 /status 查看全部待处理。"
                    ));
                }
            } else if let Some(scope) = lasting_scope {
                out.push_str(&format!(
                    "\n回复 1 允许一次、2 总是允许（涵盖：{scope}）、0 拒绝。"
                ));
            } else {
                // The approval cannot become a lasting rule, so option 2 is
                // never offered.
                out.push_str("\n回复 1 允许一次、0 拒绝。");
            }
            out
        }
        WaitingCard::Question {
            source,
            tag,
            text,
            options,
            detail,
        } => {
            let mut out = String::new();
            if let Some(tag) = tag {
                out.push_str(&format!("[{source}] 提问 ({tag})\n"));
            }
            if options.is_empty() {
                if tag.is_none() {
                    out.push_str("提问\n");
                }
                out.push_str(text.trim());
                if let Some(detail) = detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                {
                    out.push_str(&format!("\n说明：{detail}"));
                }
                match tag {
                    Some(tag) => out.push_str(&format!("\n回复回答内容 {tag}；/skip {tag} 跳过。")),
                    None => out.push_str("\n回复文字；/skip 跳过。"),
                }
            } else {
                if tag.is_none() {
                    out.push_str(&format!("提问（{} 个选项）\n", options.len()));
                } else {
                    out.push_str(&format!("{} 个选项\n", options.len()));
                }
                out.push_str(text.trim());
                if let Some(detail) = detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                {
                    out.push_str(&format!("\n说明：{detail}"));
                }
                out.push('\n');
                for (index, option) in options.iter().enumerate() {
                    out.push_str(&format!("{}. {option}\n", index + 1));
                }
                match tag {
                    Some(tag) => {
                        out.push_str(&format!("回复编号或回答内容 {tag}；/skip {tag} 跳过。"))
                    }
                    None => out.push_str("回复编号或文字；/skip 跳过。"),
                }
            }
            out
        }
        WaitingCard::Credential { label, purpose } => {
            let label = label.trim();
            let purpose = purpose.trim();
            let mut out = if label.is_empty() {
                "凭据请求".to_owned()
            } else {
                format!("凭据请求：{label}")
            };
            if !purpose.is_empty() {
                out.push_str(&format!("（{purpose}）"));
            }
            out.push_str("\n请打开 Neha 客户端安全填写；回复 0 拒绝。");
            out
        }
        WaitingCard::Takeover { text } => {
            let text = text.trim();
            if text.is_empty() {
                "请求接管运行：回复 0 暂不。".to_owned()
            } else {
                format!("请求接管运行：{text}\n回复 0 暂不。")
            }
        }
    }
}

/// One card inside a merged four-second batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BatchCard {
    /// An Approval waiting with its persisted tag.
    Approval {
        source: String,
        tag: String,
        tool: String,
        summary: String,
        cautions: Vec<Caution>,
        cross_bot: bool,
    },
    /// A Question waiting with its deterministic tag.
    Question {
        source: String,
        tag: String,
        text: String,
        cross_bot: bool,
    },
    /// A credential request (Chat only).
    Credential {
        source: String,
        label: String,
        cross_bot: bool,
    },
    /// A takeover request (Chat only).
    Takeover {
        source: String,
        text: String,
        cross_bot: bool,
    },
}

/// Collapses whitespace in one Card or summary line.
pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Truncates one collapsed field to `limit` characters.
pub(crate) fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Returns one collapsed field capped at `limit` characters, or `None` when
/// the field is empty.
pub(crate) fn short_field(text: &str, limit: usize) -> Option<String> {
    let collapsed = one_line(text);
    if collapsed.is_empty() {
        None
    } else {
        Some(truncate_chars(&collapsed, limit))
    }
}

/// Renders several blocking cards that arrived in one connection's four-second
/// window as one WeChat message.
pub(crate) fn batch_waiting_text(cards: &[BatchCard]) -> String {
    let total = cards.len();
    // One burst must stay one WeChat message: list the first cards and point
    // the User at /status for the rest instead of paginating a flood.
    let cards = &cards[..total.min(MAX_MERGED_WAITING_CARDS)];
    let mut out = if total > cards.len() {
        format!("有 {total} 条待处理请求（先列前 {} 条）：", cards.len())
    } else {
        format!("有 {total} 条待处理请求：")
    };
    let mut approvals = Vec::new();
    let mut questions = Vec::new();
    let mut credential = false;
    let mut takeover = false;
    for card in cards {
        match card {
            BatchCard::Approval {
                source,
                tag,
                tool,
                summary,
                cautions,
                cross_bot,
            } => {
                approvals.push(tag.clone());
                let tool = short_field(tool, BATCH_TOOL_LIMIT).unwrap_or_default();
                let summary = short_field(summary, BATCH_SUMMARY_LIMIT).unwrap_or_default();
                let mut line = format!("[{source}] 审批 ({tag})");
                if !tool.is_empty() {
                    line.push_str(&format!(" 工具：{tool}"));
                }
                if !summary.is_empty() {
                    line.push_str(&format!(" 摘要：{summary}"));
                }
                if !cautions.is_empty() {
                    let labels = cautions
                        .iter()
                        .map(|caution| caution_short(*caution))
                        .collect::<Vec<_>>()
                        .join("、");
                    line.push_str(&format!(" 注意：{labels}"));
                }
                if *cross_bot {
                    line.push_str("（来自另一个 Bot，请带编号回复）");
                }
                out.push('\n');
                out.push_str(&line);
            }
            BatchCard::Question {
                source,
                tag,
                text,
                cross_bot,
            } => {
                questions.push(tag.clone());
                out.push('\n');
                if *cross_bot {
                    out.push_str(&format!(
                        "[{source}] 提问 ({tag}) 请在 Neha 客户端查看并回答"
                    ));
                } else {
                    let text = short_field(text, BATCH_SUMMARY_LIMIT).unwrap_or_default();
                    out.push_str(&format!("[{source}] 提问 ({tag})"));
                    if !text.is_empty() {
                        out.push_str(&format!(" {text}"));
                    }
                }
            }
            BatchCard::Credential {
                source,
                label,
                cross_bot,
            } => {
                credential |= !*cross_bot;
                out.push('\n');
                if *cross_bot {
                    out.push_str(&format!("[{source}] 凭据请求 请在 Neha 客户端查看并填写"));
                } else {
                    let label = short_field(label, BATCH_SUMMARY_LIMIT).unwrap_or_default();
                    out.push_str(&format!("[{source}] 凭据请求"));
                    if !label.is_empty() {
                        out.push_str(&format!("：{label}"));
                    }
                }
            }
            BatchCard::Takeover {
                source,
                text,
                cross_bot,
            } => {
                takeover |= !*cross_bot;
                out.push('\n');
                if *cross_bot {
                    out.push_str(&format!("[{source}] 接管请求 请在 Neha 客户端查看并处理"));
                } else {
                    let text = short_field(text, BATCH_SUMMARY_LIMIT).unwrap_or_default();
                    out.push_str(&format!("[{source}] 接管请求"));
                    if !text.is_empty() {
                        out.push_str(&format!("：{text}"));
                    }
                }
            }
        }
    }
    let mut guide = Vec::new();
    for tag in approvals {
        guide.push(format!("审批：1 {tag} 允许一次，0 {tag} 拒绝"));
    }
    for tag in questions {
        guide.push(format!("提问：回答内容 {tag}，或 /skip {tag} 跳过"));
    }
    if credential {
        guide.push("凭据：请打开 Neha 客户端填写；回复 0 拒绝".to_owned());
    }
    if takeover {
        guide.push("接管：回复 0 暂不".to_owned());
    }
    if !guide.is_empty() {
        out.push_str("\n回复指引：");
        for line in guide {
            out.push('\n');
            out.push_str(&line);
        }
    }
    if total > cards.len() {
        out.push_str(&format!(
            "\n另有 {} 项待处理，请发送 /status 查看。",
            total - cards.len()
        ));
    }
    out
}

/// Words one approval caution as the User reads it, mirroring the client.
fn caution_text(caution: Caution) -> &'static str {
    match caution {
        Caution::NotUndoable => "此操作无法撤销",
        Caution::ChangesSecurity => "这会更改登录或安全设置",
        Caution::SharesData => "这会把数据发到这个聊天之外",
    }
}

/// The compact caution marker a merged batch line carries.
fn caution_short(caution: Caution) -> &'static str {
    match caution {
        Caution::NotUndoable => "不可撤销",
        Caution::ChangesSecurity => "更改安全设置",
        Caution::SharesData => "数据外发",
    }
}

/// Words the reach of an "always allow" as the User reads it, mirroring the
/// client's `approval.scope.*` copy.
pub(crate) fn scope_text(scope: &ApprovalScope) -> String {
    match scope {
        ApprovalScope::Shell { prefix } => format!("以“{prefix}”开头的 shell 命令"),
        ApprovalScope::Files { path } => format!("“{path}”下的文件"),
        ApprovalScope::Root {} => "Workspace 根目录下的文件".to_owned(),
        ApprovalScope::Tool { tool } => format!("{tool} 这个工具的所有动作"),
        ApprovalScope::Script { skill, script } => {
            format!("技能“{skill}”的脚本“{script}”")
        }
        ApprovalScope::Server { server } => {
            format!("MCP 服务器 {server} 的这个工具（适用于你所有启用它的 Bot）")
        }
        ApprovalScope::Screen {} => "这个 Bot 屏幕上的所有动作".to_owned(),
        ApprovalScope::LocalComputer { .. } => "你在这台本地电脑上的所有 Bot".to_owned(),
        ApprovalScope::AppControl { .. } => "这台本地电脑的应用控制".to_owned(),
        ApprovalScope::Grant { folder } => format!("写入 {folder}"),
        ApprovalScope::ReadGrant { folder } => format!("读取 {folder} 下的文件"),
        ApprovalScope::Legacy(said) => said.clone(),
    }
}

/// Returns the lasting reach one Approval offers, when it may offer one.
///
/// An approval supports a lasting answer only when it recorded a legal scope
/// and the reader-safe copy of it; a card written before either existed, and a
/// Space management action whose current policy allows itself once, offer
/// none, so the card never shows option 2 for them.
pub(crate) fn lasting_scope_text(data: &ApprovalRequested) -> Option<String> {
    // Both the recorded scope and its reader-safe copy must exist: an answer
    // that lasted would be refused without either.
    data.lasting_scope.as_ref()?;
    let display = data.lasting_scope_display.as_ref()?;
    data.path_style?;
    if data.reason == ApprovalReason::SpaceManagement {
        // The card's arguments are decoded exactly as the write would decode
        // them; a representation today's policy refuses offers no lasting
        // answer.
        let offers = neha_loop::tools::space_management_call(&data.tool, &data.arguments)
            .ok()
            .and_then(|call| neha_loop::tools::space_management_lasting_scope(&call))
            .is_some();
        if !offers {
            return None;
        }
    }
    Some(scope_text(display))
}

/// Summarises an outgoing draft for a plain-text channel card.
pub(crate) fn outgoing_draft_text(draft: &neha::record::OutgoingDraft) -> String {
    let values = &draft.values;
    let mut out = format!("外发草稿（{}）", one_line(&draft.source));
    out.push_str(&format!("\n收件人：{}", one_line(&values.to)));
    if let Some(subject) = values
        .subject
        .as_deref()
        .map(one_line)
        .filter(|s| !s.is_empty())
    {
        out.push_str(&format!("\n主题：{}", truncate_chars(&subject, 200)));
    }
    if !values.body.trim().is_empty() {
        out.push_str(&format!(
            "\n正文：{}",
            truncate_chars(&one_line(&values.body), 300)
        ));
    }
    out
}

/// Truncates one approval summary to the length a channel card carries.
pub(crate) fn truncate_summary(summary: &str) -> String {
    summary.chars().take(SUMMARY_TEXT_LIMIT).collect()
}

/// Truncates one failure text to the length a channel message carries.
pub(crate) fn truncate_error(error: &str) -> String {
    if error.trim().is_empty() {
        return "未知原因".to_owned();
    }
    error.chars().take(ERROR_TEXT_LIMIT).collect()
}

/// The Run fields one finished result reads from the projection.
struct FinishedRun {
    chat: Id,
    bot: Id,
    acting: Id,
    started_at: Option<Timestamp>,
    /// Standing Work or Automation started the Run.
    automation: bool,
    reply_text: Option<String>,
    reply_file: Option<FileView>,
    /// The last Page Card the Run's reply Messages carried, when one did.
    page: Option<FinishedRunPage>,
    /// The last action Card the Run's reply Messages carried, when one did.
    action: Option<ActionCardInput>,
    /// The last invitation Card the Run's reply Messages carried, when one did.
    invitation: Option<Id>,
}

/// One Page Card a finished Run's reply showed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FinishedRunPage {
    pub(crate) page: Id,
    pub(crate) title: String,
    pub(crate) version: u32,
}

/// Chooses the connection that answers one notice.
///
/// A Run the channel started answers through the connection that started it,
/// even after the target Bot changed. A Run the channel did not start may use
/// the acting User's connection only while that connection targets the Run's
/// Bot; a proactive message must never carry an unrelated Bot's work into a
/// WeChat conversation.
fn reply_connection_id(
    origin: Option<Id>,
    acting_connection: Option<(Id, Option<Id>)>,
    bot: Id,
) -> Option<Id> {
    match origin {
        Some(origin) => Some(origin),
        None => acting_connection
            .filter(|(_, target)| *target == Some(bot))
            .map(|(connection, _)| connection),
    }
}

/// The prefix that marks a reply whose Run used another Bot than the target.
pub(crate) fn cross_bot_prefix(name: Option<&str>) -> String {
    format!("[{}] ", name.unwrap_or("Bot"))
}

/// Returns the display name of one Bot, when it still exists.
fn bot_display_name(server: &SpaceServer, bot: Id) -> Option<String> {
    server
        .state
        .read()
        .ok()
        .and_then(|state| state.bots.get(&bot).map(|view| view.name.clone()))
}

async fn deliver_run_finished(server: &Arc<SpaceServer>, event: &Event) {
    let Ok(data) = serde_json::from_value::<RunFinished>(event.data.clone()) else {
        return;
    };
    let origin = server
        .store
        .channel_run_origin(data.run)
        .await
        .ok()
        .flatten();
    // Every terminal status ends the Run, but only a succeeded or failed one
    // sends a result. The origin row ends in all of them; a cancelled Run
    // otherwise leaks it forever.
    if matches!(data.status, RunStatus::Succeeded | RunStatus::Failed) {
        deliver_finished_result(server, event, &data, origin).await;
    }
    if origin.is_some()
        && let Err(error) = server.store.delete_channel_run_origin(data.run).await
    {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.origin_cleanup_failed",
            error = %error,
            "a finished Run's channel origin could not be removed"
        );
    }
}

/// One finished Run's delivery facts, rechecked after any asynchronous wait.
#[derive(Clone)]
struct ResultDelivery {
    origin: Option<Id>,
    acting: Id,
    bot: Id,
    chat: Id,
    long_run: bool,
    automation: bool,
    text: String,
    file: Option<FileView>,
    page: Option<FinishedRunPage>,
    invitation: Option<Id>,
}

/// Returns the connection when its cached row is still the same live binding.
///
/// A reconnect changes the token generation and a disconnect removes the row;
/// work cloned before an asynchronous wait must not reach a replaced or gone
/// WeChat account.
async fn current_connection(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
) -> Option<ChannelConnection> {
    server.channels.refresh_connection(expected.id).await.ok()?;
    let current = server.channels.connection(expected.id)?;
    (current.user_id == expected.user_id
        && current.token_generation == expected.token_generation
        && current.external_user_id == expected.external_user_id
        && !matches!(
            current.status,
            ChannelStatus::ReauthRequired | ChannelStatus::Disabled
        ))
    .then_some(current)
}

/// Revalidates one result's connection and delivery matrix before sending.
///
/// A channel-started Chat Run answers through its origin connection even after
/// a target switch; a proactive result needs the current connection, its
/// target Bot, an open window, and no mute or desktop lease.
async fn result_connection(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    delivery: &ResultDelivery,
) -> Option<ChannelConnection> {
    let current = current_connection(server, expected).await?;
    if current.user_id != delivery.acting {
        return None;
    }
    let Ok(state) = server.state.read() else {
        return None;
    };
    if delivery.origin == Some(current.id) {
        if current.last_context_token.trim().is_empty() {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_skipped",
                notice = "result",
                reason = "no_context_token",
                "a channel-started Run has no context token to answer with"
            );
            return None;
        }
        return Some(current);
    }
    if current.target_bot(&state) != Some(delivery.bot) {
        return None;
    }
    let suppressed = server
        .presence
        .suppresses(delivery.acting, NoticeKind::Result, delivery.chat);
    let muted = state.notification_muted(
        delivery.acting,
        NotificationScope::Bot { bot: delivery.bot },
        Some(delivery.bot),
    );
    let decision = delivery_decision(DeliveryInput {
        origin: false,
        kind: DeliveryKind::Result {
            long_run: delivery.long_run,
            automation: delivery.automation,
        },
        suppressed,
        muted,
        mode: current.sync_mode,
        window_open: current.proactive_window_open(now_micros()),
        active: current.status == ChannelStatus::Active,
    });
    (decision != Delivery::Skip).then_some(current)
}

/// Sends one result off the outbound loop, rechecking its connection first.
async fn deliver_result_task(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    mut delivery: ResultDelivery,
) {
    // One result's text, File, and Page image stay one contiguous run in the
    // WeChat conversation, serialized against every other message to this
    // connection.
    let _send = server.channels.lock_send(expected.id).await;
    let Some(connection) = result_connection(server, expected, &delivery).await else {
        return;
    };
    if let Err(error) = send_text_inner(server, &connection, &delivery.text).await {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "result",
            error = %error,
            "a finished Run result could not be sent"
        );
        deliver_invitation(server, &connection, &mut delivery).await;
        return;
    }
    tracing::debug!(
        target: "neha::channel",
        event = "channel.delivery_sent",
        notice = "result",
        "a finished Run result reached the phone"
    );
    if let Some(file) = &delivery.file {
        // The text send can block for seconds; deliver_file rechecks again
        // after its own asynchronous blob read.
        deliver_file(server, &connection, file, &delivery).await;
    }
    if let Some(page) = &delivery.page {
        deliver_page(server, &connection, page, &delivery).await;
    }
    deliver_invitation(server, &connection, &mut delivery).await;
}

/// Delivers one finished Run's result, when the delivery matrix admits it.
async fn deliver_finished_result(
    server: &Arc<SpaceServer>,
    event: &Event,
    data: &RunFinished,
    origin: Option<Id>,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    let Some(run) = finished_run(server, data, Some(event.seq)).await else {
        return;
    };
    let acting_connection = server.state.read().ok().and_then(|state| {
        server
            .channels
            .connection_for(run.acting)
            .map(|connection| {
                let target = connection.target_bot(&state);
                (connection.id, target)
            })
    });
    let Some(connection_id) = reply_connection_id(origin, acting_connection, run.bot) else {
        tracing::debug!(
            target: "neha::channel",
            event = "channel.delivery_skipped",
            notice = "result",
            reason = "target_bot",
            "a finished Run has no channel connection bound to its Bot"
        );
        return;
    };
    if server
        .channels
        .refresh_connection(connection_id)
        .await
        .is_err()
    {
        return;
    }
    let Some(connection) = server.channels.connection(connection_id) else {
        return;
    };
    let (target_bot, muted) = {
        let Ok(state) = server.state.read() else {
            return;
        };
        (
            connection.target_bot(&state),
            state.notification_muted(
                run.acting,
                NotificationScope::Bot { bot: run.bot },
                Some(run.bot),
            ),
        )
    };
    // The refresh may have observed a target change made while the earlier
    // lookup was in flight. Re-check the refreshed row, not the stale one.
    if origin.is_none() && target_bot != Some(run.bot) {
        return;
    }
    let suppressed = server
        .presence
        .suppresses(run.acting, NoticeKind::Result, run.chat);
    // A desktop User Run follows the long-run rule; an Automation Run is
    // pushed however short it ran, and a Run this channel started skips the
    // matrix entirely.
    let long_run = run.started_at.is_some_and(|started| {
        event
            .at
            .as_microseconds()
            .saturating_sub(started.as_microseconds())
            > LONG_RUN_US
    });
    let decision = delivery_decision(DeliveryInput {
        origin: origin.is_some(),
        kind: DeliveryKind::Result {
            long_run,
            automation: run.automation,
        },
        suppressed,
        muted,
        mode: connection.sync_mode,
        window_open: connection.proactive_window_open(now_micros()),
        active: connection.status == ChannelStatus::Active,
    });
    if decision == Delivery::Skip {
        tracing::debug!(
            target: "neha::channel",
            event = "channel.delivery_skipped",
            notice = "result",
            reason = skip_reason(muted, &connection, suppressed),
            "a finished Run did not reach the phone"
        );
        return;
    }
    if origin.is_some() && connection.last_context_token.trim().is_empty() {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_skipped",
            notice = "result",
            reason = "no_context_token",
            "a channel-started Run has no context token to answer with"
        );
        return;
    }
    let text = if data.status == RunStatus::Failed {
        format!(
            "任务失败：{}",
            truncate_error(data.error.as_deref().unwrap_or_default())
        )
    } else {
        match run
            .reply_text
            .as_deref()
            .filter(|text| !text.trim().is_empty())
        {
            Some(text) => text.to_owned(),
            None => "任务已完成。".to_owned(),
        }
    };
    // A Run whose Bot is not the connection's target still answers, marked so
    // the User knows which Bot replied after a target switch.
    let text = if target_bot != Some(run.bot) {
        format!(
            "{}{text}",
            cross_bot_prefix(bot_display_name(server, run.bot).as_deref())
        )
    } else {
        text
    };
    // A navigation-only action Card appends its Hosted link or an honest
    // Local path hint to the reply the phone reads.
    let text = match &run.action {
        Some(action) => {
            let hint = action_delivery_text(deep_link_origin(server).as_deref(), &action.target);
            format!("{text}\n\n{hint}")
        }
        None => text,
    };
    // The WeChat send, File upload, and Page preview can each take seconds, so
    // the whole delivery leaves the outbound loop. The task revalidates the
    // connection and matrix before every part it sends.
    let delivery = ResultDelivery {
        origin,
        acting: run.acting,
        bot: run.bot,
        chat: run.chat,
        long_run,
        automation: run.automation,
        text,
        file: run.reply_file,
        page: run.page,
        invitation: run.invitation,
    };
    let server = Arc::clone(server);
    let connection = connection.clone();
    tokio::spawn(async move {
        deliver_result_task(&server, &connection, delivery).await;
    });
}

/// Whether one Conversation is the private Chat a 1:1 channel carries.
///
/// A Group, a standalone Board, or a legacy Board never reaches the phone: the
/// channel's contract is one User's Chat with one Bot.
fn private_chat(state: &crate::state::State, conversation: Id) -> bool {
    state.chats.contains_key(&conversation)
}

/// Whether the 1:1 channel carries work from one Conversation.
///
/// The channel carries one User's private Chat with one Bot; a Group, a
/// standalone Board, and a legacy Board all fail closed.
fn channel_container_allowed(server: &SpaceServer, chat: Id) -> bool {
    server
        .state
        .read()
        .is_ok_and(|state| private_chat(&state, chat))
}

/// Reads the Run and its reply from the projection.
///
/// Hot state evicts a terminal Run with every Message and File after each
/// commit, so the projection is the only source still holding them when the
/// event is delivered.
async fn finished_run(
    server: &SpaceServer,
    data: &RunFinished,
    upper: Option<Seq>,
) -> Option<FinishedRun> {
    let reader = server.store.reader();
    let run = reader.run_by_id(data.run).await.ok().flatten()?;
    // A quiet Watcher check and a Subagent's own Run are not User-facing work.
    if run.quiet || run.subagent.is_some() {
        return None;
    }
    // The channel is one User's private Chat with one Bot. Nothing shared or
    // Board-shaped may leak into it.
    if !channel_container_allowed(server, run.chat) {
        return None;
    }
    let reply = data.reply.or(run.reply);
    let message = match reply {
        Some(reply) => reader.message_by_id(reply).await.ok().flatten(),
        None => None,
    };
    let reply_file = match message.as_ref().and_then(|message| message.file) {
        Some(file) => reader.file_by_id(file).await.ok().flatten(),
        None => None,
    };
    let (page, action, invitation) = finished_run_cards(server, &run, upper).await;
    Some(FinishedRun {
        chat: run.chat,
        bot: run.bot,
        acting: run.acting,
        started_at: run.started_at,
        automation: run.origin == RunOrigin::StandingWork || run.standing_work.is_some(),
        reply_text: message.map(|message| message.text),
        reply_file,
        page,
        action,
        invitation,
    })
}

/// Sends one Reply File after its text, if the channel can carry it.
///
/// A File larger than the channel's limit leaves the text in place and sends a
/// short hint instead. A media failure never rolls the text back.
async fn deliver_file(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    file: &FileView,
    delivery: &ResultDelivery,
) {
    let Some(connection) = result_connection(server, expected, delivery).await else {
        return;
    };
    if !server.channels.enabled() {
        return;
    }
    if file.size > MAX_MEDIA_BYTES {
        let hint = format!("文件「{}」超过 32 MiB，请打开 Neha 客户端查看。", file.name);
        let _ = send_text_inner(server, &connection, &hint).await;
        return;
    }
    let bytes = match read_file(server, &file.sha256, file.size).await {
        FileBody::Bytes(bytes) => bytes,
        FileBody::TooLarge => {
            // Reading the body is asynchronous; the connection may have been
            // reconnected or disconnected while the blob was fetched.
            let Some(current) = result_connection(server, &connection, delivery).await else {
                return;
            };
            let hint = format!("文件「{}」超过 32 MiB，请打开 Neha 客户端查看。", file.name);
            let _ = send_text_inner(server, &current, &hint).await;
            return;
        }
        FileBody::Failed => return,
    };
    // A 32 MiB blob read can take seconds: never upload with a replaced or
    // disconnected account's token.
    let Some(current) = result_connection(server, &connection, delivery).await else {
        return;
    };
    if current.last_context_token.trim().is_empty() {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "file",
            error_kind = "context_token",
            "a Reply File has no context token to answer with"
        );
        return;
    }
    let media = OutboundMedia {
        kind: media_kind(&file.media_type),
        name: file.name.clone(),
        media_type: file.media_type.clone(),
        bytes,
    };
    let _ = send_media_message(server, &current, &media, "file").await;
}

/// Sends one outbound media item through the protocol client.
///
/// A stale token retires the connection; every failure is logged and returns
/// `false` so the caller can fall back or leave earlier delivery untouched.
async fn send_media_message(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    media: &OutboundMedia,
    notice: &'static str,
) -> bool {
    if connection.last_context_token.trim().is_empty() {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = notice,
            error_kind = "context_token",
            "an outbound media message has no context token to answer with"
        );
        return false;
    }
    let Ok(client) = server.channels.client(connection) else {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = notice,
            error_kind = "token",
            "an outbound media message has no usable bot token"
        );
        return false;
    };
    match client
        .send_media(
            &connection.external_user_id,
            &connection.last_context_token,
            media,
        )
        .await
    {
        Ok(()) => {
            tracing::debug!(
                target: "neha::channel",
                event = "channel.delivery_sent",
                notice = notice,
                "an outbound media message reached the phone"
            );
            true
        }
        Err(ChannelError::StaleToken) => {
            server
                .channels
                .mark_reauthorization(connection.id, connection.token_generation, "stale token")
                .await;
            false
        }
        Err(_) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_failed",
                notice = notice,
                error_kind = "protocol",
                "an outbound media message could not be sent"
            );
            false
        }
    }
}

/// Reads one strictly-typed Card input of a kind from a Message.
fn card_input<T: serde::de::DeserializeOwned>(message: &MessageView, kind: &str) -> Option<T> {
    let card = message.card.as_ref()?;
    if card.kind != kind {
        return None;
    }
    serde_json::from_value(card.input.clone()?).ok()
}

/// Returns the Page Card reference of one Message, when it carries one.
fn page_card_reference(message: &MessageView) -> Option<PageCardReference> {
    card_input(message, PAGE_CARD_KIND)
}

/// Returns the action Card input of one Message, when it carries one.
fn action_card_input(message: &MessageView) -> Option<ActionCardInput> {
    card_input(message, ACTION_CARD_KIND)
}

/// Returns the invitation Card reference of one Message, when it carries one.
fn invitation_card_reference(message: &MessageView) -> Option<InvitationCardReference> {
    card_input(message, INVITATION_CARD_KIND)
}

/// The latest Card of each kind one Run's Messages carried.
#[derive(Default)]
struct RunCardScan {
    page: Option<(Seq, PageCardReference)>,
    action: Option<(Seq, ActionCardInput)>,
    invitation: Option<(Seq, InvitationCardReference)>,
}

impl RunCardScan {
    /// Records the Cards one Message of the Run carries when it is newer.
    fn observe(&mut self, message: &MessageView, run: Id) {
        if message.run != Some(run) {
            return;
        }
        if let Some(card) = page_card_reference(message)
            && self.page.as_ref().is_none_or(|(seq, _)| message.seq > *seq)
        {
            self.page = Some((message.seq, card));
        }
        if let Some(card) = action_card_input(message)
            && self
                .action
                .as_ref()
                .is_none_or(|(seq, _)| message.seq > *seq)
        {
            self.action = Some((message.seq, card));
        }
        if let Some(card) = invitation_card_reference(message)
            && self
                .invitation
                .as_ref()
                .is_none_or(|(seq, _)| message.seq > *seq)
        {
            self.invitation = Some((message.seq, card));
        }
    }
}

/// Finds the last Page, action, and invitation Card one finished Run carried.
///
/// The hot collection is read first; when it was evicted at commit, the
/// projection is paged after the Run's queue cursor up to the terminal event.
async fn finished_run_cards(
    server: &SpaceServer,
    run: &RunView,
    upper: Option<Seq>,
) -> (Option<FinishedRunPage>, Option<ActionCardInput>, Option<Id>) {
    let mut scan = RunCardScan::default();
    {
        let Ok(state) = server.state.read() else {
            return (None, None, None);
        };
        if let Ok(messages) = state.messages.try_iter() {
            for message in messages {
                scan.observe(message, run.id);
            }
        }
    }
    if scan.page.is_none() || scan.action.is_none() || scan.invitation.is_none() {
        let reader = server.store.reader();
        let mut cursor = run.seq;
        'pages: loop {
            let Ok(page) = reader
                .message_page(crate::store::read::MessagePageQuery {
                    chat: run.chat,
                    thread: None,
                    roots_only: false,
                    after: Some(cursor),
                    before: None,
                    message: None,
                    limit: 256,
                })
                .await
            else {
                break;
            };
            if page.messages.is_empty() {
                break;
            }
            let mut last = cursor;
            for message in &page.messages {
                if upper.is_some_and(|upper| message.seq >= upper) {
                    break 'pages;
                }
                last = message.seq;
                scan.observe(message, run.id);
            }
            if !page.has_more || last <= cursor {
                break;
            }
            cursor = last;
        }
    }
    let action = scan.action.map(|(_, card)| card);
    let invitation = scan.invitation.map(|(_, card)| card.invitation_id);
    let Some((_, reference)) = scan.page else {
        return (None, action, invitation);
    };
    let title = {
        let from_state = server.state.read().ok().and_then(|state| {
            state
                .pages
                .get(&reference.page)
                .map(|record| record.view.title.clone())
        });
        match from_state {
            Some(title) => Some(title),
            None => server
                .store
                .reader()
                .page_by_id(reference.page)
                .await
                .ok()
                .flatten()
                .map(|view| view.title),
        }
    };
    let page = FinishedRunPage {
        page: reference.page,
        title: title
            .and_then(|title| short_field(&title, PAGE_TITLE_LIMIT))
            .unwrap_or_else(|| "页面".to_owned()),
        version: reference.version,
    };
    (Some(page), action, invitation)
}

/// Delivers one Run Page Card after its text and File.
///
/// A public HTTPS origin gets a short link; otherwise the Space asks the
/// Desktop shell for a PNG preview and sends it as an image, falling back to a
/// plain text line with an HTML-derived summary. Every failure only warns.
async fn deliver_page(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    page: &FinishedRunPage,
    delivery: &ResultDelivery,
) {
    let Some(connection) = result_connection(server, expected, delivery).await else {
        return;
    };
    if !server.channels.enabled() || !page_readable(server, page.page, delivery.acting).await {
        return;
    }
    if let Some(origin) = deep_link_origin(server) {
        let text = page_link_text(origin.trim_end_matches('/'), page);
        if let Err(error) = send_text_inner(server, &connection, &text).await {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_failed",
                notice = "page",
                error = %error,
                "a Page link could not be sent"
            );
        }
        return;
    }
    if let Some(bytes) = server
        .page_previews
        .preview(server, page.page, connection.user_id)
        .await
        && !bytes.is_empty()
        && bytes.len() as u64 <= PAGE_PREVIEW_LIMIT
    {
        // The preview wait can be several seconds: revalidate the connection
        // and the Page access before using the rendered bytes.
        let Some(current) = result_connection(server, &connection, delivery).await else {
            return;
        };
        if !page_readable(server, page.page, delivery.acting).await {
            return;
        }
        let media = OutboundMedia {
            kind: MediaKind::Image,
            name: format!("page-{}.png", page.page),
            media_type: "image/png".to_owned(),
            bytes: bytes.to_vec(),
        };
        if send_media_message(server, &current, &media, "page").await {
            return;
        }
    }
    if result_connection(server, &connection, delivery)
        .await
        .is_none()
    {
        return;
    }
    if !page_readable(server, page.page, delivery.acting).await {
        return;
    }
    let summary = page_summary(server, page.page, delivery.acting).await;
    // The summary read is another wait: recheck both the connection and the
    // Page before the fallback text leaves.
    let Some(current) = result_connection(server, &connection, delivery).await else {
        return;
    };
    if !page_readable(server, page.page, delivery.acting).await {
        return;
    }
    let text = page_fallback_text(&page.title, summary.as_deref());
    if let Err(error) = send_text_inner(server, &current, &text).await {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "page",
            error = %error,
            "a Page fallback line could not be sent"
        );
    }
}

/// Whether the acting User may read the Page right now.
async fn page_readable(server: &SpaceServer, page: Id, acting: Id) -> bool {
    let Ok(Some(view)) = server.store.reader().page_by_id(page).await else {
        return false;
    };
    server
        .state
        .read()
        .is_ok_and(|state| state.can_read_page(&view.access, view.owner, view.chat, acting))
}

/// Returns the text that opens one Page by its public HTTPS origin.
pub(crate) fn page_link_text(origin: &str, page: &FinishedRunPage) -> String {
    format!(
        "页面：{}\n{}/api/pages/{}/content?v={}",
        page.title,
        origin.trim_end_matches('/'),
        page.page,
        page.version
    )
}

/// Returns the plain-text fallback line for one Page.
pub(crate) fn page_fallback_text(title: &str, summary: Option<&str>) -> String {
    match summary.map(str::trim).filter(|summary| !summary.is_empty()) {
        Some(summary) => format!("已生成页面：{title}（{summary}），请打开 Neha 客户端查看。"),
        None => format!("已生成页面：{title}，请打开 Neha 客户端查看。"),
    }
}

/// Returns the text one directly delivered invitation link carries.
pub(crate) fn invitation_delivery_text(url: &str) -> String {
    format!("空间邀请链接：{url}")
}

/// Resolves one invitation's derived link for the acting User's subject.
///
/// The subject comes from the delegated identity bound to the acting User;
/// every failure only warns and returns no link so a channel delivery never
/// feeds a URL back into the Model or the record.
pub(crate) async fn resolve_invitation_url(
    identity: &crate::identity::Identity,
    directory: &dyn crate::seam::SpaceDirectory,
    space_id: &str,
    acting: Id,
    invitation_id: Id,
) -> Option<String> {
    let subject = match identity.delegated_subject(acting).await {
        Ok(Some(subject)) => subject,
        Ok(None) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_failed",
                notice = "invitation",
                error_kind = "subject",
                "the acting User has no delegated subject for an invitation link"
            );
            return None;
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_failed",
                notice = "invitation",
                error_kind = "identity",
                error = %error,
                "the acting User's delegated subject could not be read"
            );
            return None;
        }
    };
    match directory
        .invitation_url_for_subject(space_id, &subject, invitation_id)
        .await
    {
        Ok(url) => Some(url),
        Err(error) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_failed",
                notice = "invitation",
                error = %error.message,
                "an invitation link could not be derived for the phone"
            );
            None
        }
    }
}

/// Sends one invitation Card's derived link once to the acting admin's WeChat.
fn take_invitation_id(delivery: &mut ResultDelivery) -> Option<Id> {
    delivery.invitation.take()
}

async fn deliver_invitation(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    delivery: &mut ResultDelivery,
) {
    let Some(invitation_id) = take_invitation_id(delivery) else {
        return;
    };
    let Some(_connection) = result_connection(server, expected, delivery).await else {
        return;
    };
    let Some(url) = resolve_invitation_url(
        &server.identity,
        server.directory.as_ref(),
        &server.space_id,
        delivery.acting,
        invitation_id,
    )
    .await
    else {
        return;
    };
    let Some(current) = result_connection(server, expected, delivery).await else {
        return;
    };
    let text = invitation_delivery_text(&url);
    if let Err(error) = send_text_inner(server, &current, &text).await {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "invitation",
            error = %error,
            "an invitation link could not be sent to the phone"
        );
    }
}

/// Returns the honest Local path guidance for one action target.
pub(crate) fn action_guidance_text(target: &ActionTarget) -> String {
    let path = match target {
        ActionTarget::Settings { section, add } => {
            let label = match section {
                SettingsSection::Preferences => "偏好设置",
                SettingsSection::Models => "模型",
                SettingsSection::Computers => "个人电脑",
                SettingsSection::Channels => "消息通道",
                SettingsSection::Approvals => "审批",
                SettingsSection::Usage => "我的用量",
                SettingsSection::Vault => "凭证库",
                SettingsSection::Account => "账号与安全",
                SettingsSection::General => "常规",
                SettingsSection::Members => "成员",
            };
            if *section == SettingsSection::Computers && *add {
                format!("设置 → {label} → 添加电脑")
            } else {
                format!("设置 → {label}")
            }
        }
        ActionTarget::RemoteAccess => {
            return "请在电脑上的 Neha 桌面端中打开「远程访问」设置".to_owned();
        }
        ActionTarget::PluginsTab { tab } => format!(
            "插件 → {}",
            match tab {
                PluginsTab::Discover => "发现",
                PluginsTab::Added => "已添加",
            }
        ),
        ActionTarget::Plugin { plugin } => format!("插件 → {plugin}"),
        ActionTarget::Automations => "自动化".to_owned(),
        ActionTarget::Board { board_id, open } => match open {
            BoardOpen::View => format!("看板 {board_id}"),
            BoardOpen::Share => format!("看板 {board_id} 的看板设置"),
        },
        ActionTarget::Group { group_id, open } => match open {
            GroupOpen::View => format!("群聊 {group_id}"),
            GroupOpen::Members => format!("群聊 {group_id} 的成员"),
        },
    };
    format!("请在电脑上的 Neha 中打开「{path}」")
}

/// Percent-encodes one query value, keeping only RFC 3986 unreserved bytes.
fn encode_query_value(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Returns the Hosted link line for one action target.
pub(crate) fn action_link_text(origin: &str, target: &ActionTarget) -> String {
    format!(
        "点开可在 Neha 中打开对应入口：{}/?action={}",
        origin.trim_end_matches('/'),
        encode_query_value(&target.dsl())
    )
}

/// Returns the channel line appended for one finished Run's action Card.
pub(crate) fn action_delivery_text(origin: Option<&str>, target: &ActionTarget) -> String {
    match origin {
        Some(origin) => action_link_text(origin, target),
        None => action_guidance_text(target),
    }
}

/// Reads a short plain-text summary of the Page's current HTML body.
async fn page_summary(server: &SpaceServer, page: Id, acting: Id) -> Option<String> {
    if !page_readable(server, page, acting).await {
        return None;
    }
    let sha256 = {
        let from_state = server.state.read().ok().and_then(|state| {
            state
                .pages
                .get(&page)
                .map(|record| record.view.sha256.clone())
        });
        match from_state {
            Some(sha256) => sha256,
            None => {
                server
                    .store
                    .reader()
                    .page_by_id(page)
                    .await
                    .ok()
                    .flatten()?
                    .sha256
            }
        }
    };
    let bytes = server.blobs.get(&sha256).await.ok()?;
    // Access can be revoked while the blob read is in flight; never derive or
    // return a summary for a Page the acting User no longer reads.
    if !page_readable(server, page, acting).await {
        return None;
    }
    let html = std::str::from_utf8(&bytes).ok()?;
    html_summary(html, PAGE_SUMMARY_LIMIT)
}

/// Strips tags and script/style bodies from one HTML document, collapses
/// whitespace, and returns at most `limit` characters of readable text.
pub(crate) fn html_summary(html: &str, limit: usize) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut text = String::new();
    let mut index = 0;
    while index < html.len() {
        let Some(relative) = html[index..].find('<') else {
            text.push_str(&html[index..]);
            break;
        };
        let tag_start = index + relative;
        text.push_str(&html[index..tag_start]);
        // One tag boundary separates adjacent block text such as
        // `</h1><p>`; whitespace collapsing trims the extra space later.
        text.push(' ');
        if lower[tag_start..].starts_with("<!--") {
            match html[tag_start + 4..].find("-->") {
                Some(end) => {
                    index = tag_start + 4 + end + 3;
                    continue;
                }
                None => break,
            }
        }
        let Some(relative_end) = html[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + relative_end;
        let inner = lower[tag_start + 1..tag_end].trim_start();
        let closes_tag = inner.starts_with('/');
        let name = inner
            .trim_start_matches('/')
            .split(|character: char| character.is_whitespace() || character == '/')
            .next()
            .unwrap_or_default();
        // A closing tag is never an opening body: `</script>` must not start a
        // second script scan that swallows the text after it.
        if !closes_tag && (name == "script" || name == "style") {
            let closing = format!("</{name}");
            let Some(end_relative) = lower[tag_end + 1..].find(&closing) else {
                break;
            };
            let closing_start = tag_end + 1 + end_relative;
            match html[closing_start..].find('>') {
                Some(close_end) => {
                    index = closing_start + close_end + 1;
                    continue;
                }
                None => break,
            }
        }
        index = tag_end + 1;
    }
    let decoded = text
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    let collapsed = one_line(&decoded);
    if collapsed.is_empty() {
        None
    } else {
        Some(truncate_chars(&collapsed, limit))
    }
}

/// One File body read for a channel message.
enum FileBody {
    /// The complete plaintext bytes.
    Bytes(Vec<u8>),
    /// The File exceeds what the channel carries.
    TooLarge,
    /// The read failed; the text already delivered stands.
    Failed,
}

async fn read_file(server: &Arc<SpaceServer>, sha256: &str, declared: u64) -> FileBody {
    if declared > MAX_MEDIA_BYTES {
        return FileBody::TooLarge;
    }
    let stream = match server.blobs.get_stream(sha256).await {
        Ok(stream) => stream,
        Err(_) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_failed",
                notice = "file",
                error_kind = "blob",
                "a Reply File could not be opened"
            );
            return FileBody::Failed;
        }
    };
    let BlobStream::Read { length, mut stream } = stream else {
        return FileBody::Failed;
    };
    if length > MAX_MEDIA_BYTES {
        return FileBody::TooLarge;
    }
    let mut bytes = Vec::with_capacity(length.min(MAX_MEDIA_BYTES) as usize);
    use futures_util::StreamExt as _;
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(_) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.delivery_failed",
                    notice = "file",
                    error_kind = "blob",
                    "a Reply File body could not be read"
                );
                return FileBody::Failed;
            }
        };
        if (bytes.len() as u64).saturating_add(chunk.len() as u64) > MAX_MEDIA_BYTES {
            return FileBody::TooLarge;
        }
        bytes.extend_from_slice(&chunk);
    }
    FileBody::Bytes(bytes)
}

/// Infers what the channel calls a File from its media type.
fn media_kind(media_type: &str) -> MediaKind {
    let media_type = media_type.to_ascii_lowercase();
    if media_type.starts_with("image/") {
        MediaKind::Image
    } else if media_type.starts_with("audio/") || media_type.starts_with("voice/") {
        MediaKind::Voice
    } else if media_type.starts_with("video/") {
        MediaKind::Video
    } else {
        MediaKind::File
    }
}

/// A short reason for one skipped delivery, for the log only.
fn skip_reason(muted: bool, connection: &ChannelConnection, suppressed: bool) -> &'static str {
    if muted {
        "muted"
    } else if suppressed {
        "presence"
    } else if connection.sync_mode == SyncMode::WechatOnly {
        "wechat_only"
    } else if connection.status != ChannelStatus::Active {
        "inactive"
    } else if !connection.proactive_window_open(now_micros()) {
        "window_closed"
    } else {
        "short_run"
    }
}

/// Refuses an origin a phone must not open.
///
/// Only an HTTPS origin reaches WeChat, and a loopback name or IP never does:
/// it would name the phone itself, not the Space.
pub(crate) fn phone_origin(origin: &str) -> Option<String> {
    let url = reqwest::Url::parse(origin).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?;
    let trimmed = host.trim_end_matches('.');
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("localhost")
        || trimmed.to_ascii_lowercase().ends_with(".localhost")
    {
        return None;
    }
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(trimmed);
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        let is_loopback = match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback(),
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
            }
        };
        if is_loopback {
            return None;
        }
    }
    Some(origin.to_owned())
}

/// Returns the HTTPS origin a waiting card links to, when it has one.
fn deep_link_origin(server: &SpaceServer) -> Option<String> {
    server
        .external_origin
        .as_deref()
        .and_then(phone_origin)
        .or_else(|| phone_origin(&server.browser_origin()))
}

/// One parsed waiting event before a connection recipient is chosen.
#[derive(Clone)]
struct WaitingPayload {
    run: Id,
    chat: Id,
    bot: Id,
    acting: Id,
    source: String,
    card: PendingCard,
}

impl WaitingPayload {
    /// Returns the stable identifier this card's deduplication uses.
    fn key(&self) -> Id {
        match &self.card {
            PendingCard::Approval { approval, .. } => *approval,
            PendingCard::Question { question, .. } => *question,
            PendingCard::Credential { request, .. } => *request,
            PendingCard::Takeover { request, .. } => *request,
        }
    }
}

/// What one waiting event asks, with the identifiers its permission and
/// answerability rules read.
#[derive(Clone)]
enum PendingCard {
    Approval {
        approval: Id,
        tool: String,
        summary: String,
        cwd: Option<String>,
        cautions: Vec<Caution>,
        lasting_scope: Option<String>,
    },
    Question {
        question: Id,
        text: String,
        options: Vec<String>,
        detail: Option<String>,
    },
    Credential {
        request: Id,
        label: String,
        purpose: String,
    },
    Takeover {
        request: Id,
        text: String,
    },
}

/// One card buffered for one connection recipient.
#[derive(Clone)]
struct WaitingEntry {
    user: Id,
    payload: WaitingPayload,
}

/// One waiting card resolved against current state at flush time.
struct ReadyWaiting {
    run: Id,
    chat: Id,
    bot: Id,
    user: Id,
    container: ContainerKind,
    source: String,
    muted: bool,
    cross_bot: bool,
    approval_tag: Option<String>,
    card: PendingCard,
}

/// SQL-loaded row for an Approval or Credential card so channel checks never
/// read evicted Hot `State::approvals` / `State::vault_requests`.
#[derive(Default)]
struct CardFacts {
    approval: Option<crate::state::ApprovalView>,
    vault_request: Option<crate::state::VaultRequestView>,
}

async fn load_card_facts(server: &SpaceServer, card: &PendingCard) -> CardFacts {
    match card {
        PendingCard::Approval { approval, .. } => CardFacts {
            approval: server
                .store
                .reader()
                .approval_by_id(*approval)
                .await
                .ok()
                .flatten(),
            vault_request: None,
        },
        PendingCard::Credential { request, .. } => CardFacts {
            approval: None,
            vault_request: server
                .store
                .reader()
                .vault_request(*request)
                .await
                .ok()
                .flatten(),
        },
        PendingCard::Question { .. } | PendingCard::Takeover { .. } => CardFacts::default(),
    }
}

#[cfg(test)]
fn card_facts_from_state(state: &crate::state::ReplayState, card: &PendingCard) -> CardFacts {
    match card {
        PendingCard::Approval { approval, .. } => CardFacts {
            approval: state.approval(*approval).cloned(),
            vault_request: None,
        },
        // Hot State keeps no Vault requests; channel delivery loads the SQL
        // row through `load_card_facts`.
        PendingCard::Credential { .. }
        | PendingCard::Question { .. }
        | PendingCard::Takeover { .. } => CardFacts::default(),
    }
}

/// Whether `user` may answer one waiting card, from the same authority the
/// client's attention list reads.
fn waiting_user_allowed_with(
    state: &State,
    payload: &WaitingPayload,
    user: Id,
    facts: &CardFacts,
) -> bool {
    pending_card_allowed_with(state, payload.chat, payload.run, &payload.card, user, facts)
}

/// Whether `user` may answer one resolved card from the same authority the
/// client's attention list reads, rechecked after an asynchronous wait.
fn pending_card_allowed_with(
    state: &State,
    chat: Id,
    run: Id,
    card: &PendingCard,
    user: Id,
    facts: &CardFacts,
) -> bool {
    match card {
        PendingCard::Approval { approval, .. } => {
            let Some(view) = facts
                .approval
                .as_ref()
                .filter(|view| view.approval == *approval)
            else {
                return false;
            };
            if view.decided.is_some() || view.expired {
                return false;
            }
            if state.is_threaded_container(chat) && !state.reads_container(chat, user) {
                return false;
            }
            state
                .approval_audience(view, user)
                .is_some_and(|audience| audience.can_answer)
        }
        PendingCard::Question { question, .. } => {
            let Some(view) = state.questions.get(question) else {
                return false;
            };
            if !view.pending() {
                return false;
            }
            let Some(run) = state.runs.get(&view.run) else {
                return false;
            };
            if run.status != RunStatus::Waiting || run.question != Some(view.question) {
                return false;
            }
            state.question_refusal(view, user).is_none()
        }
        PendingCard::Credential { request, .. } => {
            if state.container_kind(chat) != Some(ContainerKind::Chat) {
                return false;
            }
            let Some(view) = facts
                .vault_request
                .as_ref()
                .filter(|view| view.request == *request)
            else {
                return false;
            };
            if !view.pending() || view.acting != user {
                return false;
            }
            // The Run's one active wait is the authoritative proof that the
            // Credential request still waits; a request whose wait moved on
            // cannot be answered.
            if state
                .runs
                .get(&run)
                .is_none_or(|run| run.active_wait() != Some(ActiveWait::VaultRequest(*request)))
            {
                return false;
            }
            state.credential_refusal(view, user).is_none()
        }
        PendingCard::Takeover { request, .. } => {
            if state.container_kind(chat) != Some(ContainerKind::Chat) {
                return false;
            }
            let Some(run) = state.runs.get(&run) else {
                return false;
            };
            if run.status != RunStatus::Waiting || run.quiet || run.subagent.is_some() {
                return false;
            }
            let Some(waiting) = &run.waiting else {
                return false;
            };
            if waiting.reason != RunWaitReason::Takeover
                || waiting.answer.is_some()
                || waiting.request != Some(*request)
            {
                return false;
            }
            state.takeover_refusal(run, user).is_none()
        }
    }
}

/// Returns every User who may answer one waiting card.
///
/// A Chat delivers only to its acting User; a Group or Board enumerates the
/// Users its Grants let answer. Credential and Takeover cards stay in private
/// Chats.
#[cfg(test)]
fn waiting_recipients(state: &crate::state::ReplayState, payload: &WaitingPayload) -> Vec<Id> {
    let facts = card_facts_from_state(state, &payload.card);
    waiting_recipients_with(state.hot(), payload, &facts)
}

fn waiting_recipients_with(state: &State, payload: &WaitingPayload, facts: &CardFacts) -> Vec<Id> {
    match state.container_kind(payload.chat) {
        Some(ContainerKind::Chat) => {
            if waiting_user_allowed_with(state, payload, payload.acting, facts) {
                vec![payload.acting]
            } else {
                Vec::new()
            }
        }
        Some(ContainerKind::Group | ContainerKind::Board) => match &payload.card {
            PendingCard::Approval { .. } | PendingCard::Question { .. } => state
                .users
                .keys()
                .copied()
                .filter(|user| waiting_user_allowed_with(state, payload, *user, facts))
                .collect(),
            PendingCard::Credential { .. } | PendingCard::Takeover { .. } => Vec::new(),
        },
        None => Vec::new(),
    }
}

/// The display label of one Conversation: a Bot's name in a Chat, `Board ·
/// Task` in a standalone Board, or `Group · topic` in a Group.
pub(crate) async fn container_source(server: &SpaceServer, chat: Id, run: Id, bot: Id) -> String {
    let (container, label, bot_name, root) = {
        let Ok(state) = server.state.read() else {
            return "Bot".to_owned();
        };
        let container = state.container_kind(chat);
        let bot_name = state
            .bots
            .get(&bot)
            .map(|bot| bot.name.clone())
            .unwrap_or_else(|| "Bot".to_owned());
        match container {
            Some(ContainerKind::Chat) => (container, None, bot_name, None),
            Some(ContainerKind::Board) => {
                let label = state
                    .boards
                    .get(&chat)
                    .map(|board| board.name.clone())
                    .unwrap_or_else(|| "看板".to_owned());
                (container, Some(label), bot_name, None)
            }
            Some(ContainerKind::Group) => {
                let label = state
                    .groups
                    .get(&chat)
                    .map(|group| group.name.clone())
                    .unwrap_or_else(|| "群".to_owned());
                let root = state
                    .runs
                    .get(&run)
                    .map(|run| run.thread_id.unwrap_or(run.message));
                (container, Some(label), bot_name, root)
            }
            None => (None, None, bot_name, None),
        }
    };
    let root = if container == Some(ContainerKind::Board) {
        board_task_root(server, chat, run).await
    } else {
        root
    };
    match container {
        Some(ContainerKind::Chat) => bot_name,
        Some(ContainerKind::Board) => {
            let title = message_title(server, chat, root, TASK_TITLE_LIMIT)
                .await
                .unwrap_or_else(|| "任务".to_owned());
            format!("{} · {title}", label.unwrap_or_else(|| "看板".to_owned()))
        }
        Some(ContainerKind::Group) => {
            let title = message_title(server, chat, root, TASK_TITLE_LIMIT)
                .await
                .unwrap_or(bot_name);
            format!("{} · {title}", label.unwrap_or_else(|| "群".to_owned()))
        }
        None => "Bot".to_owned(),
    }
}

/// Finds the root Message of the Task one Run works in a Board, when it names
/// one.
async fn board_task_root(server: &SpaceServer, chat: Id, run: Id) -> Option<Id> {
    if let Ok(Some(task)) = server.store.reader().task_for_active_run(run).await
        && task.group == chat
    {
        return Some(task.root_message);
    }
    let (thread, fallback) = server
        .state
        .read()
        .ok()
        .and_then(|state| {
            state
                .runs
                .get(&run)
                .map(|run| (run.thread_id, Some(run.thread_id.unwrap_or(run.message))))
        })
        .unwrap_or((None, None));
    if let Some(thread) = thread
        && let Ok(Some(task)) = server.store.reader().task_for_thread(chat, thread).await
    {
        return Some(task.root_message);
    }
    fallback
}

/// Reads one Message's collapsed title from Hot state or the projection.
async fn message_title(
    server: &SpaceServer,
    chat: Id,
    root: Option<Id>,
    limit: usize,
) -> Option<String> {
    let root = root?;
    let from_state = server.state.read().ok().and_then(|state| {
        state
            .message(root, chat)
            .map(|message| message.text.clone())
    });
    let text = match from_state {
        Some(text) => Some(text),
        None => server
            .store
            .reader()
            .message_by_id(root)
            .await
            .ok()
            .flatten()
            .map(|message| message.text),
    };
    text.and_then(|text| short_field(&text, limit))
}

/// Buffers one waiting Event for every connection whose User may answer it.
async fn enqueue_waiting(
    server: &Arc<SpaceServer>,
    event: &Event,
    batch: &mut WaitingBatch<WaitingEntry>,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    let Some(payload) = waiting_payload(server, event).await else {
        return;
    };
    let facts = load_card_facts(server, &payload.card).await;
    let recipients = {
        let Ok(state) = server.state.read() else {
            return;
        };
        waiting_recipients_with(&state, &payload, &facts)
    };
    if recipients.is_empty() {
        return;
    }
    let source = container_source(server, payload.chat, payload.run, payload.bot).await;
    let payload = WaitingPayload { source, ..payload };
    let key = payload.key();
    let now = now_micros();
    for connection in server.channels.connections() {
        if recipients.contains(&connection.user_id) {
            batch.push(
                connection.id,
                key,
                WaitingEntry {
                    user: connection.user_id,
                    payload: payload.clone(),
                },
                now,
            );
        }
    }
}

/// Flushes every connection's four-second window that has elapsed.
async fn flush_waiting(
    server: &Arc<SpaceServer>,
    batch: &mut WaitingBatch<WaitingEntry>,
    now: i64,
) {
    for (connection_id, entries) in batch.due(now) {
        deliver_waiting_connection(server, connection_id, entries, now).await;
    }
}

/// Resolves current state and delivers one connection's due waiting cards as
/// one message.
///
/// Each entry is re-checked against current state: an answered or expired
/// card, a lost permission, a mute, a viewing lease, or a closed matrix drops
/// it. A channel-origin Chat card still answers through `Origin`; every other
/// card follows the proactive matrix.
async fn deliver_waiting_connection(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<WaitingEntry>,
    now: i64,
) {
    deliver_waiting_connection_mode(server, connection_id, entries, now, true).await;
}

/// Graceful-stop variant: awaits the actual send inside the outbound task.
async fn deliver_waiting_connection_waited(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<WaitingEntry>,
    now: i64,
) {
    deliver_waiting_connection_mode(server, connection_id, entries, now, false).await;
}

async fn deliver_waiting_connection_mode(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<WaitingEntry>,
    now: i64,
    spawn: bool,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    if server
        .channels
        .refresh_connection(connection_id)
        .await
        .is_err()
    {
        return;
    }
    let Some(connection) = server.channels.connection(connection_id) else {
        return;
    };
    let mut ready = Vec::new();
    let mut entry_facts = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.user != connection.user_id {
            continue;
        }
        let facts = load_card_facts(server, &entry.payload.card).await;
        entry_facts.push((entry, facts));
    }
    {
        let Ok(state) = server.state.read() else {
            return;
        };
        let target_bot = connection.target_bot(&state);
        for (entry, facts) in entry_facts {
            if !waiting_user_allowed_with(&state, &entry.payload, entry.user, &facts) {
                continue;
            }
            let Some(container) = state.container_kind(entry.payload.chat) else {
                continue;
            };
            if let Some(ready_entry) = ready_waiting(
                &state,
                &entry.payload,
                entry.user,
                container,
                target_bot,
                &facts,
            ) {
                ready.push(ready_entry);
            }
        }
    }
    if ready.is_empty() {
        return;
    }
    let mut deliverable = Vec::new();
    for entry in ready {
        let origin = if entry.container == ContainerKind::Chat {
            server
                .store
                .channel_run_origin(entry.run)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        // A Chat waiting card from another Bot is not this connection's
        // delivery unless the channel started its Run: keep the one-to-one
        // Chat rule. A Board or Group card is addressed by its answerable User
        // instead, whatever Bot asked.
        if entry.cross_bot && origin != Some(connection.id) {
            tracing::debug!(
                target: "neha::channel",
                event = "channel.delivery_skipped",
                notice = "waiting",
                reason = "target_bot",
                "a Chat waiting card from another Bot did not reach the phone"
            );
            continue;
        }
        if origin == Some(connection.id) {
            if connection.last_context_token.trim().is_empty() {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.delivery_skipped",
                    notice = "waiting",
                    reason = "no_context_token",
                    "a channel-started waiting card has no context token to answer with"
                );
                continue;
            }
        } else {
            let suppressed =
                server
                    .presence
                    .suppresses(entry.user, NoticeKind::Waiting, entry.chat);
            let decision = delivery_decision(DeliveryInput {
                origin: false,
                kind: DeliveryKind::Waiting,
                suppressed,
                muted: entry.muted,
                mode: connection.sync_mode,
                window_open: connection.proactive_window_open(now),
                active: connection.status == ChannelStatus::Active,
            });
            if decision == Delivery::Skip {
                tracing::debug!(
                    target: "neha::channel",
                    event = "channel.delivery_skipped",
                    notice = "waiting",
                    reason = waiting_skip_reason(entry.muted, &connection, suppressed),
                    "a waiting card did not reach the phone"
                );
                continue;
            }
        }
        deliverable.push(entry);
    }
    if deliverable.is_empty() {
        return;
    }
    // Approval tags are persisted for this connection when the card flushes.
    let mut cards = Vec::with_capacity(deliverable.len());
    for mut entry in deliverable {
        if let PendingCard::Approval { approval, .. } = &entry.card {
            let Some(tag) = server
                .channels
                .tag_for_approval(connection.id, *approval)
                .await
            else {
                continue;
            };
            entry.approval_tag = Some(tag);
        }
        cards.push(entry);
    }
    if cards.is_empty() {
        return;
    }
    let server = Arc::clone(server);
    let connection = connection.clone();
    if spawn {
        tokio::spawn(deliver_waiting_task(server, connection, cards));
    } else {
        deliver_waiting_task(server, connection, cards).await;
    }
}

/// Sends one connection's due waiting cards after re-checking live state.
async fn deliver_waiting_task(
    server: Arc<SpaceServer>,
    connection: ChannelConnection,
    cards: Vec<ReadyWaiting>,
) {
    let _send = server.channels.lock_send(connection.id).await;
    let Some(current) = current_connection(&server, &connection).await else {
        return;
    };
    // The four-second window and the send I/O can change the proactive
    // matrix. Origin cards still answer through their connection; every
    // other card re-runs the live matrix, and the text is rebuilt from the
    // cards that survive it.
    let mut live = Vec::new();
    for mut entry in cards {
        let origin = if entry.container == ContainerKind::Chat {
            server
                .store
                .channel_run_origin(entry.run)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let facts = load_card_facts(&server, &entry.card).await;
        let (allowed, cross_bot, suppressed, muted) = {
            let Ok(state) = server.state.read() else {
                return;
            };
            let target_bot = current.target_bot(&state);
            let cross_bot = entry.container == ContainerKind::Chat && target_bot != Some(entry.bot);
            let muted = match entry.container {
                ContainerKind::Chat => state.notification_muted(
                    entry.user,
                    NotificationScope::Bot { bot: entry.bot },
                    Some(entry.bot),
                ),
                ContainerKind::Group => state.notification_muted(
                    entry.user,
                    NotificationScope::Group { group: entry.chat },
                    Some(entry.bot),
                ),
                ContainerKind::Board => state.notification_muted(
                    entry.user,
                    NotificationScope::Board { board: entry.chat },
                    Some(entry.bot),
                ),
            };
            (
                pending_card_allowed_with(
                    &state,
                    entry.chat,
                    entry.run,
                    &entry.card,
                    entry.user,
                    &facts,
                ),
                cross_bot,
                server
                    .presence
                    .suppresses(entry.user, NoticeKind::Waiting, entry.chat),
                muted,
            )
        };
        if !allowed {
            continue;
        }
        // The target Bot may have changed since the four-second window
        // opened; every rendered card uses the live cross-Bot answer.
        entry.cross_bot = cross_bot;
        if origin == Some(current.id) {
            if current.last_context_token.trim().is_empty() {
                continue;
            }
            live.push(entry);
            continue;
        }
        if cross_bot {
            continue;
        }
        let decision = delivery_decision(DeliveryInput {
            origin: false,
            kind: DeliveryKind::Waiting,
            suppressed,
            muted,
            mode: current.sync_mode,
            window_open: current.proactive_window_open(now_micros()),
            active: current.status == ChannelStatus::Active,
        });
        if decision == Delivery::Skip {
            continue;
        }
        live.push(entry);
    }
    if live.is_empty() {
        return;
    }
    let mut text = if live.len() == 1 {
        single_waiting_text(&server, &live[0]).await
    } else {
        merged_waiting_text(&live)
    };
    if let Some(origin) = deep_link_origin(&server) {
        text.push('\n');
        text.push_str(&origin);
    }
    match send_text_inner(&server, &current, &text).await {
        Ok(()) => {
            // Only cards that actually left this process count as
            // delivered; a bare reply never answers a card that is still
            // waiting out its four-second window.
            let delivered: Vec<DeliveredCard> = live.iter().map(delivered_card_for).collect();
            server.channels.record_delivered(current.id, &delivered);
            tracing::debug!(
                target: "neha::channel",
                event = "channel.delivery_sent",
                notice = "waiting",
                "a waiting card reached the phone"
            );
        }
        Err(error) => tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "waiting",
            error = %error,
            "a waiting card could not be sent"
        ),
    }
}

/// Resolves one buffered card against current state and the connection's
/// effective target Bot.
fn ready_waiting(
    state: &State,
    payload: &WaitingPayload,
    user: Id,
    container: ContainerKind,
    target_bot: Option<Id>,
    facts: &CardFacts,
) -> Option<ReadyWaiting> {
    let cross_bot = container == ContainerKind::Chat && target_bot != Some(payload.bot);
    let muted = match container {
        ContainerKind::Chat => state.notification_muted(
            user,
            NotificationScope::Bot { bot: payload.bot },
            Some(payload.bot),
        ),
        ContainerKind::Group => state.notification_muted(
            user,
            NotificationScope::Group {
                group: payload.chat,
            },
            Some(payload.bot),
        ),
        ContainerKind::Board => state.notification_muted(
            user,
            NotificationScope::Board {
                board: payload.chat,
            },
            Some(payload.bot),
        ),
    };
    let card = match &payload.card {
        PendingCard::Approval {
            approval,
            lasting_scope,
            ..
        } => {
            let view = facts
                .approval
                .as_ref()
                .filter(|view| view.approval == *approval)?;
            let audience = state.approval_audience(view, user)?;
            if !audience.can_answer {
                return None;
            }
            PendingCard::Approval {
                approval: *approval,
                tool: audience.tool,
                summary: truncate_summary(&audience.summary),
                cwd: audience.cwd,
                cautions: audience.cautions,
                lasting_scope: if container == ContainerKind::Chat && user == payload.acting {
                    lasting_scope.clone()
                } else {
                    None
                },
            }
        }
        PendingCard::Question { question, .. } => {
            let view = state.questions.get(question)?;
            if !view.pending() {
                return None;
            }
            let run = state.runs.get(&view.run)?;
            if run.status != RunStatus::Waiting || run.question != Some(view.question) {
                return None;
            }
            if state.question_refusal(view, user).is_some() {
                return None;
            }
            PendingCard::Question {
                question: *question,
                text: view.input.text.clone(),
                options: view.input.options.clone().unwrap_or_default(),
                detail: view.input.detail.clone(),
            }
        }
        PendingCard::Credential {
            request,
            label,
            purpose,
        } => {
            if container != ContainerKind::Chat {
                return None;
            }
            PendingCard::Credential {
                request: *request,
                label: label.clone(),
                purpose: purpose.clone(),
            }
        }
        PendingCard::Takeover { request, text } => {
            if container != ContainerKind::Chat {
                return None;
            }
            PendingCard::Takeover {
                request: *request,
                text: text.clone(),
            }
        }
    };
    Some(ReadyWaiting {
        run: payload.run,
        chat: payload.chat,
        bot: payload.bot,
        user,
        container,
        source: payload.source.clone(),
        muted,
        cross_bot,
        approval_tag: None,
        card,
    })
}

/// Maps one resolved waiting card to the delivered-card registry key.
fn delivered_card_for(card: &ReadyWaiting) -> DeliveredCard {
    match &card.card {
        PendingCard::Approval { approval, .. } => DeliveredCard {
            kind: DeliveredCardKind::Approval,
            id: *approval,
        },
        PendingCard::Question { question, .. } => DeliveredCard {
            kind: DeliveredCardKind::Question,
            id: *question,
        },
        PendingCard::Credential { request, .. } => DeliveredCard {
            kind: DeliveredCardKind::Vault,
            id: *request,
        },
        PendingCard::Takeover { request, .. } => DeliveredCard {
            kind: DeliveredCardKind::Takeover,
            id: *request,
        },
    }
}

/// Renders one card that arrived alone in a connection's batch.
async fn single_waiting_text(server: &SpaceServer, card: &ReadyWaiting) -> String {
    let shared = card.container != ContainerKind::Chat;
    let cross_bot = card.cross_bot;
    let mut text = match &card.card {
        PendingCard::Approval {
            tool,
            summary,
            cwd,
            cautions,
            lasting_scope,
            ..
        } => {
            let pending = pending_approvals_in_chat(server, card.chat).await;
            let single = !shared && !cross_bot && waiting_total(server, card.chat).await == 1;
            waiting_text(&WaitingCard::Approval {
                source: card.source.clone(),
                tag: card
                    .approval_tag
                    .clone()
                    .unwrap_or_else(|| "#A?".to_owned()),
                tool: tool.clone(),
                summary: summary.clone(),
                cwd: cwd.clone(),
                cautions: cautions.clone(),
                lasting_scope: lasting_scope.clone(),
                pending,
                single,
                cross_bot,
                shared,
            })
        }
        PendingCard::Question {
            question,
            text,
            options,
            detail,
        } => {
            if cross_bot {
                let tag = question_tag(*question);
                format!(
                    "有一条待处理请求，请在 Neha 客户端查看并回答。提问编号 {tag}；也可回复 回答内容 {tag} 或 /skip {tag}。"
                )
            } else {
                // A Question is bare-answerable only when it is the Chat's only
                // waiting item; with another card waiting, tag it like a list.
                let tag = (shared || cross_bot || waiting_total(server, card.chat).await > 1)
                    .then(|| question_tag(*question));
                waiting_text(&WaitingCard::Question {
                    source: card.source.clone(),
                    tag,
                    text: text.clone(),
                    options: options.clone(),
                    detail: detail.clone(),
                })
            }
        }
        PendingCard::Credential { label, purpose, .. } => {
            if cross_bot {
                "有一条待处理请求，请在 Neha 客户端查看并回答。".to_owned()
            } else {
                waiting_text(&WaitingCard::Credential {
                    label: label.clone(),
                    purpose: purpose.clone(),
                })
            }
        }
        PendingCard::Takeover { text, .. } => {
            if cross_bot {
                "有一条待处理请求，请在 Neha 客户端查看并回答。".to_owned()
            } else {
                waiting_text(&WaitingCard::Takeover { text: text.clone() })
            }
        }
    };
    // An Approval names its Bot in the title; the other cards do not, so a
    // reply that switched its target Bot still says which Bot is waiting.
    if cross_bot && !matches!(card.card, PendingCard::Approval { .. }) {
        text = format!(
            "{}{text}",
            cross_bot_prefix(bot_display_name(server, card.bot).as_deref())
        );
    }
    text
}

/// Renders several cards from one connection's four-second window.
fn merged_waiting_text(cards: &[ReadyWaiting]) -> String {
    let batch = cards
        .iter()
        .map(|card| match &card.card {
            PendingCard::Approval {
                tool,
                summary,
                cautions,
                ..
            } => BatchCard::Approval {
                source: card.source.clone(),
                tag: card
                    .approval_tag
                    .clone()
                    .unwrap_or_else(|| "#A?".to_owned()),
                tool: tool.clone(),
                summary: summary.clone(),
                cautions: cautions.clone(),
                cross_bot: card.cross_bot,
            },
            PendingCard::Question { question, text, .. } => BatchCard::Question {
                source: card.source.clone(),
                tag: question_tag(*question),
                text: text.clone(),
                cross_bot: card.cross_bot,
            },
            PendingCard::Credential { label, .. } => BatchCard::Credential {
                source: card.source.clone(),
                label: label.clone(),
                cross_bot: card.cross_bot,
            },
            PendingCard::Takeover { text, .. } => BatchCard::Takeover {
                source: card.source.clone(),
                text: text.clone(),
                cross_bot: card.cross_bot,
            },
        })
        .collect::<Vec<_>>();
    batch_waiting_text(&batch)
}

/// A short reason for one skipped waiting delivery, for the log only.
fn waiting_skip_reason(
    muted: bool,
    connection: &ChannelConnection,
    suppressed: bool,
) -> &'static str {
    if muted {
        "muted"
    } else if suppressed {
        "presence"
    } else if connection.sync_mode == SyncMode::WechatOnly {
        "wechat_only"
    } else if connection.status != ChannelStatus::Active {
        "inactive"
    } else {
        "window_closed"
    }
}

/// Returns whether a Run's wait is an unanswered takeover request that counts
/// as a pending item in the channel.
pub(crate) fn takeover_wait_pending(waiting: &crate::state::RunWaitView) -> bool {
    waiting.reason == RunWaitReason::Takeover
        && waiting.answer.is_none()
        && waiting.request.is_some()
}

/// Counts every item this Chat still waits on, not only Approvals.
///
/// A bare number answers the oldest Approval only when it is the Chat's only
/// waiting item; a Question or Credential request makes the number ambiguous.
async fn waiting_total(server: &SpaceServer, chat: Id) -> usize {
    let approvals = server
        .store
        .reader()
        .pending_approvals(Some(chat), false)
        .await
        .map_or(0, |rows| {
            rows.iter()
                .filter(|view| view.chat == chat && view.decided.is_none() && !view.expired)
                .count()
        });
    let vault = server
        .store
        .reader()
        .pending_vault_requests(None, Some(chat), false)
        .await
        .map_or(0, |rows| {
            rows.iter()
                .filter(|view| view.chat == chat && view.pending())
                .count()
        });
    server.state.read().map_or(approvals + vault, |state| {
        let questions = state
            .questions
            .values()
            .filter(|view| {
                view.chat == chat
                    && view.decision.is_none()
                    && view.answer.is_none()
                    && !view.closed
                    && !view.expired
            })
            .count();
        let takeover = state
            .runs
            .values()
            .filter(|view| {
                view.chat == chat && view.waiting.as_ref().is_some_and(takeover_wait_pending)
            })
            .count();
        approvals + questions + vault + takeover
    })
}

/// Counts the Approvals this Chat still waits on.
async fn pending_approvals_in_chat(server: &SpaceServer, chat: Id) -> usize {
    server
        .store
        .reader()
        .pending_approvals(Some(chat), false)
        .await
        .map_or(0, |rows| {
            rows.iter()
                .filter(|view| view.chat == chat && view.decided.is_none() && !view.expired)
                .count()
        })
}

/// Parses one waiting event into the fields every card needs.
///
/// A waiting card reads Hot state, where a pending Approval, Question, or
/// Credential request still lives. The id the event names must still be
/// pending, or an answer recorded before delivery makes the card stale.
async fn waiting_payload(server: &SpaceServer, event: &Event) -> Option<WaitingPayload> {
    match event.kind {
        EventKind::ApprovalRequested => {
            let data = serde_json::from_value::<ApprovalRequested>(event.data.clone()).ok()?;
            if event.acting != Some(data.acting) {
                return None;
            }
            if !approval_pending(server, data.approval).await {
                return None;
            }
            let lasting_scope = data
                .outgoing_draft
                .is_none()
                .then(|| lasting_scope_text(&data))
                .flatten();
            let summary = match &data.outgoing_draft {
                Some(draft) => format!("{}\n{}", data.summary.trim(), outgoing_draft_text(draft)),
                None => data.summary,
            };
            Some(WaitingPayload {
                run: data.run,
                chat: data.chat,
                bot: data.bot,
                acting: data.acting,
                source: String::new(),
                card: PendingCard::Approval {
                    approval: data.approval,
                    tool: data.tool,
                    summary,
                    cwd: data.cwd,
                    cautions: data.cautions,
                    lasting_scope,
                },
            })
        }
        EventKind::QuestionRequested => {
            let data = serde_json::from_value::<QuestionRequested>(event.data.clone()).ok()?;
            if event.acting != Some(data.acting) {
                return None;
            }
            if !question_pending(server, data.question) {
                return None;
            }
            Some(WaitingPayload {
                run: data.run,
                chat: data.chat,
                bot: data.bot,
                acting: data.acting,
                source: String::new(),
                card: PendingCard::Question {
                    question: data.question,
                    text: data.input.text,
                    options: data.input.options.unwrap_or_default(),
                    detail: data.input.detail,
                },
            })
        }
        EventKind::VaultRequested => {
            let data = serde_json::from_value::<VaultRequested>(event.data.clone()).ok()?;
            if event.acting != Some(data.acting) {
                return None;
            }
            if !vault_request_pending(server, data.request).await {
                return None;
            }
            Some(WaitingPayload {
                run: data.run,
                chat: data.chat,
                bot: data.bot,
                acting: data.acting,
                source: String::new(),
                card: PendingCard::Credential {
                    request: data.request,
                    label: data.label,
                    purpose: data.purpose,
                },
            })
        }
        EventKind::RunWaiting => {
            let data = serde_json::from_value::<RunWaiting>(event.data.clone()).ok()?;
            // Only a pending takeover request with a request id asks the User
            // for an answer; a control wait says the User already holds the screen.
            if data.reason != RunWaitReason::Takeover || data.answer.is_some() {
                return None;
            }
            let request = data.request?;
            let state = server.state.read().ok()?;
            let run = state.runs.get(&data.run)?;
            if run.quiet || run.subagent.is_some() {
                return None;
            }
            // The User answered or the Run resumed before delivery: the
            // request is no longer pending.
            let pending = run
                .waiting
                .as_ref()
                .is_some_and(|wait| takeover_wait_pending(wait) && wait.request == data.request);
            if !pending {
                return None;
            }
            Some(WaitingPayload {
                run: data.run,
                chat: run.chat,
                bot: run.bot,
                acting: run.acting,
                source: String::new(),
                card: PendingCard::Takeover {
                    request,
                    text: data.text.unwrap_or_default(),
                },
            })
        }
        _ => None,
    }
}

/// The delivery one finished Run would produce, for the channel's tests.
#[cfg(feature = "test-support")]
pub async fn finished_run_for_test(server: &SpaceServer, data: &RunFinished) -> Option<(Id, Id)> {
    finished_run(server, data, None)
        .await
        .map(|run| (run.chat, run.bot))
}

/// Drives the real waiting delivery entry point for the channel's tests.
///
/// A true answer means the Event passed the permission gate: at least one
/// User in the Space may answer its card. A false answer is a stale, unknown,
/// or unauthorised Event. With no channel connection loaded, the gate still
/// answers from state, so a test proves the permission rule without sending.
#[cfg(feature = "test-support")]
pub async fn deliver_waiting_for_test(server: &Arc<SpaceServer>, event: &Event) -> bool {
    let Some(payload) = waiting_payload(server, event).await else {
        return false;
    };
    let facts = load_card_facts(server, &payload.card).await;
    let Ok(state) = server.state.read() else {
        return false;
    };
    !waiting_recipients_with(&state, &payload, &facts).is_empty()
}

/// Returns whether the Approval the event named still waits for an answer.
async fn approval_pending(server: &SpaceServer, approval: Id) -> bool {
    server
        .store
        .reader()
        .approval_by_id(approval)
        .await
        .ok()
        .flatten()
        .is_some_and(|view| view.decided.is_none() && !view.expired)
}

/// Returns whether the Question the event named still waits for an answer.
fn question_pending(server: &SpaceServer, question: Id) -> bool {
    server.state.read().is_ok_and(|state| {
        state.questions.get(&question).is_some_and(|view| {
            view.pending()
                && state.runs.get(&view.run).is_some_and(|run| {
                    run.status == RunStatus::Waiting && run.question == Some(view.question)
                })
        })
    })
}

/// Returns whether the Credential request the event named still waits.
async fn vault_request_pending(server: &SpaceServer, request: Id) -> bool {
    server
        .store
        .reader()
        .vault_request(request)
        .await
        .ok()
        .flatten()
        .is_some_and(|view| view.pending())
}

/// How one Board Task ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerminalOutcome {
    Completed,
    Failed,
}

impl TerminalOutcome {
    fn state(self) -> TaskState {
        match self {
            Self::Completed => TaskState::Completed,
            Self::Failed => TaskState::Failed,
        }
    }
}

/// One Board Task terminal result buffered for its owner's connection.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TerminalEntry {
    board: Id,
    board_name: String,
    task: Id,
    title: String,
    outcome: TerminalOutcome,
    reason: Option<String>,
    bot: Option<Id>,
    /// The Record position of the terminal transition this entry reports.
    transition_seq: i64,
}

/// Buffers one Board Task terminal event for its owner's connection.
async fn enqueue_terminal(
    server: &Arc<SpaceServer>,
    event: &Event,
    batch: &mut TerminalBatch<TerminalEntry>,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    let Ok(data) = serde_json::from_value::<TaskStateChanged>(event.data.clone()) else {
        return;
    };
    let outcome = match data.state {
        TaskState::Completed => TerminalOutcome::Completed,
        TaskState::Failed => TerminalOutcome::Failed,
        // A canceled Task is the User's own action and never pushes.
        _ => return,
    };
    let Some(task) = server
        .store
        .reader()
        .task_by_id(data.task)
        .await
        .ok()
        .flatten()
    else {
        return;
    };
    let snapshot = {
        let Ok(state) = server.state.read() else {
            return;
        };
        // A later transition (for example the Task reopened to Ready) may have
        // already been applied to Hot state before this Event is delivered.
        if task.state != outcome.state() {
            return;
        }
        if !state.reads_conversation(task.group, task.owner) {
            return;
        }
        let Some(board) = state.boards.get(&task.group) else {
            return;
        };
        let board_name =
            short_field(&board.name, TASK_TITLE_LIMIT).unwrap_or_else(|| "看板".to_owned());
        let event_bot = match event.author {
            Author::Bot(bot) => Some(bot),
            Author::User(_) => None,
        };
        let run_bot = data
            .run
            .and_then(|run| state.runs.get(&run))
            .map(|run| run.bot);
        let bot = data
            .bot
            .or(event_bot)
            .or(run_bot)
            .or(task.claimed_by)
            .or(task.assignee);
        let muted = state.notification_muted(
            task.owner,
            NotificationScope::Board { board: task.group },
            bot,
        );
        (
            task.owner,
            task.group,
            board_name,
            task.root_message,
            bot,
            muted,
        )
    };
    let (owner, board, board_name, root, bot, muted) = snapshot;
    let Some(connection) = server.channels.connection_for(owner) else {
        return;
    };
    let now = now_micros();
    if connection.status != ChannelStatus::Active
        || connection.sync_mode != SyncMode::Smart
        || !connection.proactive_window_open(now)
        || muted
        || server.presence.viewing(owner, board)
    {
        return;
    }
    let title = {
        let from_state = server.state.read().ok().and_then(|state| {
            state
                .message(root, board)
                .map(|message| message.text.clone())
        });
        let text = match from_state {
            Some(text) => Some(text),
            None => server
                .store
                .reader()
                .message_by_id(root)
                .await
                .ok()
                .flatten()
                .map(|message| message.text),
        };
        text.and_then(|text| short_field(&text, TASK_TITLE_LIMIT))
            .unwrap_or_else(|| "任务".to_owned())
    };
    let reason = match outcome {
        TerminalOutcome::Failed => data
            .reason
            .as_deref()
            .and_then(|reason| short_field(reason, TASK_REASON_LIMIT)),
        TerminalOutcome::Completed => None,
    };
    batch.push(
        connection.id,
        event.seq.as_i64(),
        TerminalEntry {
            board,
            board_name,
            task: data.task,
            title,
            outcome,
            reason,
            bot,
            transition_seq: event.seq.as_i64(),
        },
        now,
    );
}

/// Flushes every connection's Board Task window whose sliding deadline passed.
async fn flush_terminal(
    server: &Arc<SpaceServer>,
    batch: &mut TerminalBatch<TerminalEntry>,
    now: i64,
) {
    for (connection_id, entries) in batch.due(now) {
        deliver_terminal_connection(server, connection_id, entries, now).await;
    }
}

/// Re-checks delivery conditions and sends one connection's Board Task results
/// as a single message.
async fn deliver_terminal_connection(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<TerminalEntry>,
    now: i64,
) {
    deliver_terminal_connection_mode(server, connection_id, entries, now, true).await;
}

/// Graceful-stop variant: awaits the summary and send inside the outbound task.
async fn deliver_terminal_connection_waited(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<TerminalEntry>,
    now: i64,
) {
    deliver_terminal_connection_mode(server, connection_id, entries, now, false).await;
}

async fn deliver_terminal_connection_mode(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<TerminalEntry>,
    now: i64,
    spawn: bool,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    if server
        .channels
        .refresh_connection(connection_id)
        .await
        .is_err()
    {
        return;
    }
    let Some(connection) = server.channels.connection(connection_id) else {
        return;
    };
    let owner = connection.user_id;
    if connection.status != ChannelStatus::Active
        || connection.sync_mode != SyncMode::Smart
        || !connection.proactive_window_open(now)
    {
        return;
    }
    let task_ids: Vec<Id> = entries.iter().map(|entry| entry.task).collect();
    let Ok(tasks) = server.store.reader().tasks_by_ids(&task_ids).await else {
        return;
    };
    let live: Vec<TerminalEntry> = {
        let Ok(state) = server.state.read() else {
            return;
        };
        live_terminal_entries_with(&state, &server.presence, owner, entries, &tasks)
    };
    if live.is_empty() {
        return;
    }
    if spawn {
        // The assist call and the WeChat send leave the outbound loop; the
        // task rechecks its connection and each Board's delivery conditions.
        let server = Arc::clone(server);
        let connection = connection.clone();
        tokio::spawn(async move {
            deliver_terminal_task(&server, &connection, owner, live).await;
        });
    } else {
        deliver_terminal_task(server, &connection, owner, live).await;
    }
}

/// Rechecks one connection and the live entries after an asynchronous wait.
async fn recheck_terminal(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    owner: Id,
    entries: Vec<TerminalEntry>,
) -> Option<(ChannelConnection, Vec<TerminalEntry>)> {
    let current = current_connection(server, expected).await?;
    if current.user_id != owner
        || current.status != ChannelStatus::Active
        || current.sync_mode != SyncMode::Smart
        || !current.proactive_window_open(now_micros())
    {
        return None;
    }
    let task_ids: Vec<Id> = entries.iter().map(|entry| entry.task).collect();
    let tasks = server.store.reader().tasks_by_ids(&task_ids).await.ok()?;
    let state = server.state.read().ok()?;
    let live = live_terminal_entries_with(&state, &server.presence, owner, entries, &tasks);
    (!live.is_empty()).then_some((current, live))
}

/// Whether two entry lists name the same transitions in the same order.
fn same_terminal_entries(left: &[TerminalEntry], right: &[TerminalEntry]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            left.task == right.task && left.transition_seq == right.transition_seq
        })
}

/// Sends one buffered Board Task report off the outbound loop.
async fn deliver_terminal_task(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    owner: Id,
    entries: Vec<TerminalEntry>,
) {
    let Some((current, live)) = recheck_terminal(server, expected, owner, entries).await else {
        return;
    };
    if live.len() == 1 {
        send_terminal_text(server, &current, &terminal_single_text(&live[0])).await;
        return;
    }
    let text = terminal_batch_text(server, owner, &live).await;
    let Some((current_after, live_after)) =
        recheck_terminal(server, &current, owner, live.clone()).await
    else {
        return;
    };
    // A Board viewed, muted, or reopened during the Model wait changes the
    // batch. The Model's summary no longer describes it, so send the current
    // entries' deterministic report rather than dropping the remaining work.
    let text = if same_terminal_entries(&live, &live_after) {
        text
    } else if live_after.len() == 1 {
        terminal_single_text(&live_after[0])
    } else {
        terminal_fallback_text(&live_after)
    };
    send_terminal_text(server, &current_after, &text).await;
}

/// Sends one Board Task result message and logs its outcome.
async fn send_terminal_text(server: &Arc<SpaceServer>, connection: &ChannelConnection, text: &str) {
    match send_text(server, connection, text).await {
        Ok(()) => tracing::debug!(
            target: "neha::channel",
            event = "channel.delivery_sent",
            notice = "terminal",
            "a Board Task result reached the phone"
        ),
        Err(error) => tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "terminal",
            error = %error,
            "a Board Task result could not be sent"
        ),
    }
}

/// Filters one connection's Board Task entries against current access, mute,
/// and desktop viewing: a Board being viewed suppresses all of its entries.
#[cfg(test)]
fn live_terminal_entries(
    state: &State,
    presence: &crate::presence::Presence,
    owner: Id,
    entries: Vec<TerminalEntry>,
) -> Vec<TerminalEntry> {
    let tasks: HashMap<Id, crate::state::TaskView> = state
        .tasks
        .iter()
        .map(|(id, task)| (*id, task.clone()))
        .collect();
    live_terminal_entries_with(state, presence, owner, entries, &tasks)
}

fn live_terminal_entries_with(
    state: &State,
    presence: &crate::presence::Presence,
    owner: Id,
    entries: Vec<TerminalEntry>,
    tasks: &HashMap<Id, crate::state::TaskView>,
) -> Vec<TerminalEntry> {
    let viewing: HashSet<Id> = entries
        .iter()
        .map(|entry| entry.board)
        .filter(|board| presence.viewing(owner, *board))
        .collect();
    // A Task edited after it finished (title, tags, assignee) advances
    // `changed_seq` without reopening it. Keep the newest terminal transition
    // for each Task and accept it while that Task is still in the matching
    // state, so such an edit cannot drop the notice; a reopened Task fails the
    // state check, and a later terminal transition supersedes the older one.
    let mut latest: HashMap<Id, i64> = HashMap::new();
    for entry in &entries {
        latest
            .entry(entry.task)
            .and_modify(|transition| *transition = (*transition).max(entry.transition_seq))
            .or_insert(entry.transition_seq);
    }
    entries
        .into_iter()
        .filter(|entry| latest.get(&entry.task) == Some(&entry.transition_seq))
        .filter(|entry| {
            state.reads_conversation(entry.board, owner)
                && tasks
                    .get(&entry.task)
                    .is_some_and(|task| task.state == entry.outcome.state())
                && !state.notification_muted(
                    owner,
                    NotificationScope::Board { board: entry.board },
                    entry.bot,
                )
                && !viewing.contains(&entry.board)
        })
        .collect()
}

/// The deterministic short line for one Board Task result.
fn terminal_single_text(entry: &TerminalEntry) -> String {
    match entry.outcome {
        TerminalOutcome::Completed => format!("「完成」{} · {}", entry.board_name, entry.title),
        TerminalOutcome::Failed => match entry
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
        {
            Some(reason) => format!("「失败」{} · {}：{reason}", entry.board_name, entry.title),
            None => format!("「失败」{} · {}", entry.board_name, entry.title),
        },
    }
}

/// Builds the redacted JSON input of the merged summary.
///
/// Only a bounded Board name, Task title, and terminal state enter. A failure
/// reason is free text a Bot wrote and can echo file contents or private
/// data, so it stays in the local deterministic report and never reaches the
/// assist Model. No Message body, File content, or Vault value enters.
fn terminal_assist_input(entries: &[TerminalEntry]) -> String {
    let items = entries
        .iter()
        .map(|entry| {
            let mut item = serde_json::Map::new();
            item.insert(
                "board".to_owned(),
                serde_json::json!(
                    short_field(&entry.board_name, TASK_TITLE_LIMIT)
                        .unwrap_or_else(|| "Board".to_owned())
                ),
            );
            item.insert(
                "task".to_owned(),
                serde_json::json!(
                    short_field(&entry.title, TASK_TITLE_LIMIT)
                        .unwrap_or_else(|| "Task".to_owned())
                ),
            );
            item.insert(
                "state".to_owned(),
                serde_json::json!(match entry.outcome {
                    TerminalOutcome::Completed => "completed",
                    TerminalOutcome::Failed => "failed",
                }),
            );
            serde_json::Value::Object(item)
        })
        .collect::<Vec<_>>();
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_owned())
}

/// Accepts a generated summary only when it is short, non-empty, and plain
/// text without a code fence.
pub(crate) fn valid_terminal_summary(output: &str) -> Option<String> {
    let trimmed = output.trim();
    if trimmed.is_empty()
        || trimmed.contains("```")
        || trimmed.chars().count() > TERMINAL_SUMMARY_LIMIT
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// The deterministic Board-grouped fallback for a merged Task result.
fn terminal_fallback_text(entries: &[TerminalEntry]) -> String {
    let mut lines = Vec::new();
    let mut boards: Vec<(&str, Vec<&TerminalEntry>)> = Vec::new();
    for entry in entries {
        match boards
            .iter_mut()
            .find(|(name, _)| *name == entry.board_name.as_str())
        {
            Some((_, list)) => list.push(entry),
            None => boards.push((entry.board_name.as_str(), vec![entry])),
        }
    }
    for (board, list) in boards {
        for entry in list {
            let outcome = match entry.outcome {
                TerminalOutcome::Completed => "完成",
                TerminalOutcome::Failed => "失败",
            };
            lines.push(format!("{board}：{}（{outcome}）", entry.title));
        }
    }
    let text = lines.join("\n");
    if text.chars().count() <= TERMINAL_FALLBACK_LIMIT {
        return text;
    }
    // Drop whole trailing lines instead of cutting one line in half, and say
    // how many Tasks the message could not list.
    let mut out = String::new();
    let mut used = 0_usize;
    let mut omitted = 0_usize;
    for (index, line) in lines.iter().enumerate() {
        let remaining = lines.len() - index;
        let newline = usize::from(!out.is_empty());
        let note = format!("\n另有 {remaining} 项未列出").chars().count();
        let width = line.chars().count();
        if used + newline + width + note > TERMINAL_FALLBACK_LIMIT {
            omitted = remaining;
            break;
        }
        if newline == 1 {
            out.push('\n');
            used += 1;
        }
        out.push_str(line);
        used += width;
    }
    if omitted > 0 {
        out.push_str(&format!("\n另有 {omitted} 项未列出"));
    }
    out
}

/// Summarizes several Board Task results with one assist call, falling back to
/// the deterministic list when the Model is unavailable or invalid.
async fn terminal_batch_text(server: &SpaceServer, owner: Id, entries: &[TerminalEntry]) -> String {
    // A very large burst keeps the bounded deterministic list: the Model
    // input must stay small and may not silently omit Tasks from a summary.
    if entries.len() > MAX_TERMINAL_ASSIST_TASKS {
        return terminal_fallback_text(entries);
    }
    let input = terminal_assist_input(entries);
    if input.len() > MAX_TERMINAL_ASSIST_BYTES {
        return terminal_fallback_text(entries);
    }
    let prompt = AssistPrompt::new(AssistKind::WechatBatch, TERMINAL_ASSIST_SYSTEM, input);
    let prompt = match terminal_attribution_bot(entries) {
        Some(bot) => prompt.with_attribution_bot(bot),
        None => prompt,
    };
    let summary = server.assist_complete(owner, prompt).await;
    terminal_summary_result(summary.as_deref(), entries)
}

/// The Bot a merged summary belongs to, when every entry that names one
/// names the same Bot. A mixed batch keeps the default attribution.
fn terminal_attribution_bot(entries: &[TerminalEntry]) -> Option<Id> {
    let mut bots = entries.iter().map(|entry| entry.bot);
    let first = bots.next()??;
    bots.all(|bot| bot == Some(first)).then_some(first)
}

/// Picks the Model's valid summary or the deterministic fallback list.
fn terminal_summary_result(output: Option<&str>, entries: &[TerminalEntry]) -> String {
    output
        .and_then(valid_terminal_summary)
        .unwrap_or_else(|| terminal_fallback_text(entries))
}

/// Whether a connection's 24-hour window is near enough to expiry to remind.
pub(crate) fn keepalive_window_due(now: i64, last_inbound_at: Option<i64>) -> bool {
    let Some(last) = last_inbound_at else {
        return false;
    };
    let remaining = last.saturating_add(PROACTIVE_WINDOW_US).saturating_sub(now);
    (KEEPALIVE_REMIND_MIN_US..=KEEPALIVE_REMIND_MAX_US).contains(&remaining)
}

/// Whether one unfinished Run keeps the User's window worth reminding.
pub(crate) fn keepalive_run_qualifies(
    status: RunStatus,
    started_at_us: Option<i64>,
    standing: bool,
    now: i64,
) -> bool {
    if !matches!(
        status,
        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
    ) {
        return false;
    }
    standing || started_at_us.is_some_and(|started| now.saturating_sub(started) > LONG_RUN_US)
}

/// Whether one Standing Work item is an upcoming Schedule due in the next day.
pub(crate) fn keepalive_schedule_qualifies(
    owner_matches: bool,
    paused: bool,
    done: bool,
    is_schedule: bool,
    next_due_us: Option<i64>,
    now: i64,
) -> bool {
    owner_matches
        && !paused
        && !done
        && is_schedule
        && next_due_us
            .is_some_and(|due| due >= now && due <= now.saturating_add(PROACTIVE_WINDOW_US))
}

/// Returns whether the User has work that justifies a reminder.
///
/// Only the User's own Runs and Automations count: a Schedule another Member
/// created on a shared Bot is their work, not this User's.
fn keepalive_has_work(state: &State, user: Id, now: i64) -> bool {
    let runs = state.runs.values().any(|run| {
        if run.acting != user || run.quiet || run.subagent.is_some() {
            return false;
        }
        let standing = run.origin == RunOrigin::StandingWork || run.standing_work.is_some();
        let started = run.started_at.map(Timestamp::as_microseconds).or_else(|| {
            state
                .run_activity
                .get(&run.id)
                .map(|at| at.as_microseconds())
        });
        keepalive_run_qualifies(run.status, started, standing, now)
    });
    if runs {
        return true;
    }
    state.standing_work.values().any(|work| {
        keepalive_schedule_qualifies(
            work.creator == user,
            work.paused,
            work.done,
            matches!(work.trigger, StandingTrigger::Schedule(_)),
            work.next_due.map(Timestamp::as_microseconds),
            now,
        )
    })
}

/// Returns whether this exact 24-hour window was already reminded.
fn keepalive_already_reminded(
    reminded: &HashMap<Id, i64>,
    connection: Id,
    last_inbound_at: i64,
) -> bool {
    reminded.get(&connection) == Some(&last_inbound_at)
}

/// Sends at most one calm reminder per 24-hour window and connection.
async fn keepalive_tick(
    server: &Arc<SpaceServer>,
    reminded: &Arc<std::sync::Mutex<HashMap<Id, i64>>>,
    now: i64,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    let connections = server.channels.connections();
    let live: HashSet<Id> = connections.iter().map(|connection| connection.id).collect();
    let mut due = Vec::new();
    {
        let Ok(mut guard) = reminded.lock() else {
            return;
        };
        guard.retain(|connection, _| live.contains(connection));
        for connection in connections {
            if connection.status != ChannelStatus::Active || connection.sync_mode != SyncMode::Smart
            {
                continue;
            }
            // Without a context token every send would fail; skip it instead
            // of warning once a minute for the whole 24-hour window.
            if connection.last_context_token.trim().is_empty() {
                continue;
            }
            let Some(last) = connection.last_inbound_at else {
                continue;
            };
            if !keepalive_window_due(now, Some(last)) {
                continue;
            }
            if keepalive_already_reminded(&guard, connection.id, last) {
                continue;
            }
            let (has_work, muted) = {
                let Ok(state) = server.state.read() else {
                    continue;
                };
                let bot = connection.target_bot(&state);
                let muted = match bot {
                    Some(bot) => state.notification_muted(
                        connection.user_id,
                        NotificationScope::Bot { bot },
                        Some(bot),
                    ),
                    None => {
                        state.notification_muted(connection.user_id, NotificationScope::Space, None)
                    }
                };
                (keepalive_has_work(&state, connection.user_id, now), muted)
            };
            if !has_work || muted {
                continue;
            }
            // Mark before spawning so the next tick cannot send a second copy
            // while this one is in flight; a failure clears the mark again.
            guard.insert(connection.id, last);
            due.push((connection, last));
        }
    }
    for (connection, last) in due {
        let server = Arc::clone(server);
        let reminded = Arc::clone(reminded);
        tokio::spawn(async move {
            let Some(current) = current_connection(&server, &connection).await else {
                forget_reminder(&reminded, connection.id, last);
                return;
            };
            let still_due = {
                let Ok(state) = server.state.read() else {
                    forget_reminder(&reminded, connection.id, last);
                    return;
                };
                let bot = current.target_bot(&state);
                let muted = match bot {
                    Some(bot) => state.notification_muted(
                        current.user_id,
                        NotificationScope::Bot { bot },
                        Some(bot),
                    ),
                    None => {
                        state.notification_muted(current.user_id, NotificationScope::Space, None)
                    }
                };
                current.user_id == connection.user_id
                    && current.status == ChannelStatus::Active
                    && current.sync_mode == SyncMode::Smart
                    && !current.last_context_token.trim().is_empty()
                    && keepalive_window_due(now_micros(), current.last_inbound_at)
                    && !muted
                    && keepalive_has_work(&state, current.user_id, now_micros())
            };
            if !still_due {
                forget_reminder(&reminded, connection.id, last);
                return;
            }
            match send_text(&server, &current, KEEPALIVE_TEXT).await {
                Ok(()) => tracing::debug!(
                    target: "neha::channel",
                    event = "channel.keepalive_sent",
                    "a nearly expired WeChat window reminder reached the phone"
                ),
                Err(error) => {
                    forget_reminder(&reminded, connection.id, last);
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.keepalive_failed",
                        error = %error,
                        "a 24-hour window reminder could not be sent"
                    );
                }
            }
        });
    }
}

/// Clears a reminder mark when this window's send did not happen.
fn forget_reminder(reminded: &Arc<std::sync::Mutex<HashMap<Id, i64>>>, connection: Id, last: i64) {
    if let Ok(mut guard) = reminded.lock()
        && guard.get(&connection) == Some(&last)
    {
        guard.remove(&connection);
    }
}

/// The typing state one channel task keeps across heartbeats.
#[derive(Default)]
struct TypingState {
    /// Each Run's channel origin, cached for as long as the Run appears in the
    /// live state. `None` says the Run was not started by a channel.
    origins: HashMap<Id, Option<Id>>,
    /// The connections whose indicator is currently on.
    typed: HashSet<Id>,
}

/// Returns whether one connection may report a typing indicator now.
pub(crate) fn typing_ready(connection: &ChannelConnection) -> bool {
    connection.status == ChannelStatus::Active
        && !connection.last_context_token.trim().is_empty()
        && connection
            .token
            .as_deref()
            .is_some_and(|token| !token.is_empty())
}

/// Reports the typing indicator once, in the background, after an inbound
/// message started work.
///
/// The User just wrote, so the indicator must appear within a second rather
/// than on the next ten-second heartbeat. Every failure is silent and the
/// inbound path never waits for it.
pub(crate) fn trigger_typing(server: &Arc<SpaceServer>, connection: &ChannelConnection) {
    if !typing_ready(connection) {
        return;
    }
    let server = Arc::clone(server);
    let connection = connection.clone();
    tokio::spawn(async move {
        let Some(ticket) = server.channels.typing_ticket(&connection).await else {
            return;
        };
        let Ok(client) = server.channels.client(&connection) else {
            return;
        };
        let _ = client
            .set_typing(&connection.external_user_id, &ticket, true)
            .await;
    });
}

/// Reports the typing indicator for the active Runs this channel started.
///
/// Every failure is silent: a typing indicator is cosmetic and must never
/// disturb delivery. Tickets stay in memory for as long as their connection.
async fn typing_tick(server: &Arc<SpaceServer>, state: &mut TypingState) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    // Only a Run that is working and User-facing may type. Keeping the origin
    // of non-channel Runs as `None` avoids one store read per heartbeat.
    let running: Vec<Id> = {
        let Ok(state) = server.state.read() else {
            return;
        };
        state
            .runs
            .values()
            .filter(|run| run.status == RunStatus::Running && !run.quiet && run.subagent.is_none())
            .map(|run| run.id)
            .collect()
    };
    let running_ids: HashSet<Id> = running.iter().copied().collect();
    state.origins.retain(|run, _| running_ids.contains(run));
    let mut current = HashMap::new();
    for run in running {
        let origin = match state.origins.get(&run) {
            Some(origin) => *origin,
            None => match server.store.channel_run_origin(run).await {
                Ok(origin) => {
                    state.origins.insert(run, origin);
                    origin
                }
                // A failed read retries on the next heartbeat.
                Err(_) => continue,
            },
        };
        if let Some(connection) = typing_due(RunStatus::Running, origin) {
            current.insert(run, connection);
        }
    }
    let active_connections: HashSet<Id> = current.values().copied().collect();
    let stopped: Vec<Id> = state
        .typed
        .iter()
        .copied()
        .filter(|connection| !active_connections.contains(connection))
        .collect();
    for connection in stopped {
        stop_typing(server, connection).await;
        state.typed.remove(&connection);
    }
    let mut reported = HashSet::new();
    for connection_id in current.values() {
        if !reported.insert(*connection_id) {
            continue;
        }
        let Some(connection) = server.channels.connection(*connection_id) else {
            continue;
        };
        if !typing_ready(&connection) {
            continue;
        }
        let Some(ticket) = server.channels.typing_ticket(&connection).await else {
            continue;
        };
        let Ok(client) = server.channels.client(&connection) else {
            continue;
        };
        if client
            .set_typing(&connection.external_user_id, &ticket, true)
            .await
            .is_ok()
        {
            state.typed.insert(*connection_id);
        }
    }
}

/// Best-effort cancels the indicator of one connection whose Runs ended.
async fn stop_typing(server: &Arc<SpaceServer>, connection: Id) {
    let Some(connection) = server.channels.connection(connection) else {
        return;
    };
    if !typing_ready(&connection) {
        return;
    }
    let Some(ticket) = server.channels.typing_ticket(&connection).await else {
        return;
    };
    let Ok(client) = server.channels.client(&connection) else {
        return;
    };
    let _ = client
        .set_typing(&connection.external_user_id, &ticket, false)
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{
        BoardView, ChatView, ColdAccess as _, ColdSnapshot, GroupView, ReplayState, State,
    };

    fn smart() -> DeliveryInput {
        DeliveryInput {
            origin: false,
            kind: DeliveryKind::Result {
                long_run: true,
                automation: false,
            },
            suppressed: false,
            muted: false,
            mode: SyncMode::Smart,
            window_open: true,
            active: true,
        }
    }

    fn short_result(automation: bool) -> DeliveryInput {
        DeliveryInput {
            kind: DeliveryKind::Result {
                long_run: false,
                automation,
            },
            ..smart()
        }
    }

    #[test]
    fn the_delivery_matrix_answers_every_row() {
        // A channel-started Run always answers, even against every
        // suppression at once.
        assert_eq!(
            delivery_decision(DeliveryInput {
                origin: true,
                ..smart()
            }),
            Delivery::Origin
        );
        assert_eq!(
            delivery_decision(DeliveryInput {
                origin: true,
                suppressed: true,
                muted: true,
                mode: SyncMode::WechatOnly,
                window_open: false,
                active: false,
                ..smart()
            }),
            Delivery::Origin
        );
        // A short desktop result never reaches the phone.
        assert_eq!(delivery_decision(short_result(false)), Delivery::Skip);
        // A long one does, while every precondition holds.
        assert_eq!(delivery_decision(smart()), Delivery::Proactive);
        // Each precondition alone skips it.
        assert_eq!(
            delivery_decision(DeliveryInput {
                suppressed: true,
                ..smart()
            }),
            Delivery::Skip
        );
        assert_eq!(
            delivery_decision(DeliveryInput {
                muted: true,
                ..smart()
            }),
            Delivery::Skip
        );
        assert_eq!(
            delivery_decision(DeliveryInput {
                mode: SyncMode::WechatOnly,
                ..smart()
            }),
            Delivery::Skip
        );
        assert_eq!(
            delivery_decision(DeliveryInput {
                window_open: false,
                ..smart()
            }),
            Delivery::Skip
        );
        assert_eq!(
            delivery_decision(DeliveryInput {
                active: false,
                ..smart()
            }),
            Delivery::Skip
        );
        // A waiting card reaches the phone without the two-minute rule.
        assert_eq!(
            delivery_decision(DeliveryInput {
                kind: DeliveryKind::Waiting,
                ..smart()
            }),
            Delivery::Proactive
        );
        assert_eq!(
            delivery_decision(DeliveryInput {
                kind: DeliveryKind::Waiting,
                mode: SyncMode::WechatOnly,
                ..smart()
            }),
            Delivery::Skip
        );
    }

    #[test]
    fn a_short_automation_result_reaches_the_phone() {
        // Standing Work may finish in seconds; the User was not at the desk,
        // so it is pushed without the two-minute rule.
        assert_eq!(delivery_decision(short_result(true)), Delivery::Proactive);
        // The other smart rules still decide it.
        for input in [
            DeliveryInput {
                suppressed: true,
                ..short_result(true)
            },
            DeliveryInput {
                muted: true,
                ..short_result(true)
            },
            DeliveryInput {
                window_open: false,
                ..short_result(true)
            },
            DeliveryInput {
                active: false,
                ..short_result(true)
            },
            DeliveryInput {
                mode: SyncMode::WechatOnly,
                ..short_result(true)
            },
        ] {
            assert_eq!(delivery_decision(input), Delivery::Skip);
        }
    }

    #[test]
    fn a_proactive_notice_only_uses_a_connection_bound_to_its_bot() {
        let acting = Id::new();
        let origin = Id::new();
        let bot = Id::new();
        let other = Id::new();
        // A Run this channel started answers through its origin connection,
        // even after the target Bot changed.
        assert_eq!(
            reply_connection_id(Some(origin), Some((acting, Some(bot))), bot),
            Some(origin)
        );
        assert_eq!(
            reply_connection_id(Some(origin), Some((acting, Some(other))), bot),
            Some(origin)
        );
        // A Run it did not start needs a connection that targets its Bot.
        assert_eq!(
            reply_connection_id(None, Some((acting, Some(bot))), bot),
            Some(acting)
        );
        assert_eq!(
            reply_connection_id(None, Some((acting, Some(other))), bot),
            None
        );
        assert_eq!(reply_connection_id(None, Some((acting, None)), bot), None);
        assert_eq!(reply_connection_id(None, None, bot), None);
    }

    #[test]
    fn a_cross_bot_reply_is_prefixed_with_the_bots_name() {
        assert_eq!(cross_bot_prefix(Some("Ada")), "[Ada] ");
        assert_eq!(cross_bot_prefix(None), "[Bot] ");
    }

    #[test]
    fn typing_follows_a_running_run_that_came_from_the_channel() {
        let connection = Id::new();
        assert_eq!(
            typing_due(RunStatus::Running, Some(connection)),
            Some(connection)
        );
        assert_eq!(typing_due(RunStatus::Running, None), None);
        assert_eq!(typing_due(RunStatus::Queued, Some(connection)), None);
        assert_eq!(typing_due(RunStatus::Waiting, Some(connection)), None);
        assert_eq!(typing_due(RunStatus::Succeeded, Some(connection)), None);
        assert_eq!(typing_due(RunStatus::Failed, Some(connection)), None);
    }

    fn approval_card(lasting_scope: Option<&str>, pending: usize) -> WaitingCard {
        WaitingCard::Approval {
            source: "Ada".to_owned(),
            tag: "#A2".to_owned(),
            tool: "shell".to_owned(),
            summary: "run git status".to_owned(),
            cwd: Some("/work/neha".to_owned()),
            cautions: vec![Caution::NotUndoable],
            lasting_scope: lasting_scope.map(str::to_owned),
            pending,
            single: pending == 1,
            cross_bot: false,
            shared: false,
        }
    }

    #[test]
    fn a_cross_bot_or_mixed_approval_never_invites_a_bare_number() {
        let mut cross = approval_card(Some("以“git”开头的 shell 命令"), 1);
        if let WaitingCard::Approval {
            single, cross_bot, ..
        } = &mut cross
        {
            *single = false;
            *cross_bot = true;
        }
        let text = waiting_text(&cross);
        assert!(text.contains("另一个 Bot"));
        assert!(text.contains("1 #A2"));
        assert!(!text.contains("一次性允许全部"));
        assert!(!text.contains("\n回复 1 允许一次、2"));

        let mut mixed = approval_card(Some("以“git”开头的 shell 命令"), 1);
        if let WaitingCard::Approval { single, .. } = &mut mixed {
            *single = false;
        }
        let text = waiting_text(&mixed);
        assert!(text.contains("其它待处理事项"));
        assert!(text.contains("1 #A2"));
        assert!(!text.contains("\n回复 1 允许一次、2"));
    }

    #[test]
    fn an_approval_card_shows_its_fields_and_the_right_answers() {
        let text = waiting_text(&approval_card(Some("以“git”开头的 shell 命令"), 1));
        assert!(text.contains("[Ada] 审批请求 (#A2)"));
        assert!(text.contains("工具：shell"));
        assert!(text.contains("内容：run git status"));
        assert!(text.contains("运行于 /work/neha"));
        assert!(text.contains("注意：此操作无法撤销"));
        assert!(
            text.contains(
                "回复 1 允许一次、2 总是允许（涵盖：以“git”开头的 shell 命令）、0 拒绝。"
            )
        );

        // An Approval that cannot become a lasting rule never offers option 2.
        let text = waiting_text(&approval_card(None, 1));
        assert!(text.contains("回复 1 允许一次、0 拒绝。"));
        assert!(!text.contains("2 总是允许"));
        assert!(!text.contains("总是允许"));

        // Several cards wait, so the reply names the tag or allows all.
        let text = waiting_text(&approval_card(Some("以“git”开头的 shell 命令"), 2));
        assert!(text.contains("本 Chat 有 2 条待批操作。"));
        assert!(text.contains("1 #A2 允许一次"));
        assert!(text.contains("2 #A2 总是允许（涵盖：以“git”开头的 shell 命令）"));
        assert!(text.contains("0 #A2 拒绝"));
        assert!(text.contains("全部允许"));
    }

    #[test]
    fn a_summary_stops_at_the_card_limit() {
        let long = "审".repeat(600);
        let truncated = truncate_summary(&long);
        assert_eq!(truncated.chars().count(), SUMMARY_TEXT_LIMIT);
        assert!(long.starts_with(&truncated));
        assert_eq!(truncate_summary("run git status"), "run git status");
    }

    #[test]
    fn a_lasting_scope_is_worded_for_the_user() {
        assert_eq!(
            scope_text(&ApprovalScope::Shell {
                prefix: "git".to_owned()
            }),
            "以“git”开头的 shell 命令"
        );
        assert_eq!(
            scope_text(&ApprovalScope::Files {
                path: "logs".to_owned()
            }),
            "“logs”下的文件"
        );
        assert_eq!(
            scope_text(&ApprovalScope::Root {}),
            "Workspace 根目录下的文件"
        );
        assert_eq!(
            scope_text(&ApprovalScope::Script {
                skill: "ops".to_owned(),
                script: "deploy.sh".to_owned()
            }),
            "技能“ops”的脚本“deploy.sh”"
        );
        assert_eq!(
            scope_text(&ApprovalScope::Grant {
                folder: "/work".to_owned()
            }),
            "写入 /work"
        );
        assert_eq!(
            scope_text(&ApprovalScope::Legacy("anything old".to_owned())),
            "anything old"
        );
        // Cautions mirror the client's Chinese copy.
        assert_eq!(caution_text(Caution::NotUndoable), "此操作无法撤销");
        assert_eq!(
            caution_text(Caution::ChangesSecurity),
            "这会更改登录或安全设置"
        );
        assert_eq!(
            caution_text(Caution::SharesData),
            "这会把数据发到这个聊天之外"
        );
    }

    #[test]
    fn waiting_cards_number_every_question_option_and_detail() {
        let question = waiting_text(&WaitingCard::Question {
            source: "Ada".to_owned(),
            tag: None,
            text: "Which one?".to_owned(),
            options: vec!["First".to_owned(), "Second".to_owned()],
            detail: Some("The deploy target".to_owned()),
        });
        assert!(question.contains("提问（2 个选项）"));
        assert!(question.contains("Which one?"));
        assert!(question.contains("说明：The deploy target"));
        assert!(question.contains("1. First"));
        assert!(question.contains("2. Second"));
        assert!(question.contains("回复编号或文字；/skip 跳过。"));

        let open = waiting_text(&WaitingCard::Question {
            source: "Ada".to_owned(),
            tag: None,
            text: "Say something".to_owned(),
            options: Vec::new(),
            detail: None,
        });
        assert!(open.contains("提问\nSay something"));
        assert!(open.contains("回复文字；/skip 跳过。"));

        // A Credential card names what is asked for and why.
        assert_eq!(
            waiting_text(&WaitingCard::Credential {
                label: "GitHub token".to_owned(),
                purpose: "push the release branch".to_owned(),
            }),
            "凭据请求：GitHub token（push the release branch）\n\
             请打开 Neha 客户端安全填写；回复 0 拒绝。"
        );
        assert_eq!(
            waiting_text(&WaitingCard::Credential {
                label: String::new(),
                purpose: String::new(),
            }),
            "凭据请求\n请打开 Neha 客户端安全填写；回复 0 拒绝。"
        );
        assert_eq!(
            waiting_text(&WaitingCard::Takeover {
                text: "请接管桌面".to_owned()
            }),
            "请求接管运行：请接管桌面\n回复 0 暂不。"
        );
        assert_eq!(
            waiting_text(&WaitingCard::Takeover {
                text: String::new()
            }),
            "请求接管运行：回复 0 暂不。"
        );
    }

    #[test]
    fn only_an_https_public_origin_reaches_the_phone() {
        assert_eq!(
            phone_origin("https://neha.example.com"),
            Some("https://neha.example.com".to_owned())
        );
        assert_eq!(phone_origin("http://neha.example.com"), None);
        assert_eq!(phone_origin("https://localhost"), None);
        assert_eq!(phone_origin("https://localhost:8443"), None);
        assert_eq!(phone_origin("https://space.localhost"), None);
        assert_eq!(phone_origin("https://127.0.0.1"), None);
        assert_eq!(phone_origin("https://127.0.1.1:8443"), None);
        assert_eq!(phone_origin("https://[::1]"), None);
        assert_eq!(phone_origin("https://[::1]:8443"), None);
        assert_eq!(phone_origin("https://[::ffff:127.0.0.1]:8443"), None);
        assert_eq!(phone_origin("https://user@neha.example.com"), None);
        assert_eq!(
            phone_origin("https://neha.example.com/path"),
            Some("https://neha.example.com/path".to_owned())
        );
        assert_eq!(
            phone_origin("https://[2001:db8::1]:8443"),
            Some("https://[2001:db8::1]:8443".to_owned())
        );
    }

    #[test]
    fn takeover_wait_pending_ignores_answered_or_control_waits() {
        use crate::state::RunWaitView;
        use neha::record::TakeoverAnswer;

        let answered = RunWaitView {
            reason: RunWaitReason::Takeover,
            request: Some(Id::new()),
            text: Some("help".to_owned()),
            answer: Some(TakeoverAnswer::NotNow),
            computer: None,
        };
        let control = RunWaitView {
            reason: RunWaitReason::Takeover,
            request: None,
            text: None,
            answer: None,
            computer: None,
        };
        let pending = RunWaitView {
            reason: RunWaitReason::Takeover,
            request: Some(Id::new()),
            text: Some("help".to_owned()),
            answer: None,
            computer: None,
        };
        assert!(!takeover_wait_pending(&answered));
        assert!(!takeover_wait_pending(&control));
        assert!(takeover_wait_pending(&pending));
    }

    #[test]
    fn a_failure_text_stops_at_the_channel_limit() {
        assert_eq!(truncate_error("backend exploded"), "backend exploded");
        assert_eq!(truncate_error("   "), "未知原因");
        let long = "错".repeat(600);
        let truncated = truncate_error(&long);
        assert_eq!(truncated.chars().count(), ERROR_TEXT_LIMIT);
        assert!(long.starts_with(&truncated));
    }

    #[test]
    fn a_media_type_picks_the_channel_kind() {
        assert_eq!(media_kind("image/png"), MediaKind::Image);
        assert_eq!(media_kind("audio/silk"), MediaKind::Voice);
        assert_eq!(media_kind("video/mp4"), MediaKind::Video);
        assert_eq!(media_kind("application/pdf"), MediaKind::File);
        assert_eq!(media_kind("IMAGE/JPEG"), MediaKind::Image);
    }

    #[test]
    fn only_a_private_chat_reaches_the_channel() {
        let owner = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let board = Id::new();
        let mut state = State::default();
        state.chats.insert(
            chat,
            ChatView {
                id: chat,
                owner,
                bot,
                status: crate::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
            },
        );
        state.groups.insert(
            group,
            GroupView {
                description: None,
                id: group,
                owner,
                name: "Team".to_owned(),
                created: Timestamp::UNIX_EPOCH,
                members: Vec::new(),
                everyone: None,
                status: crate::state::ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
                background: None,
                canvas: None,
                canvas_present: None,
                last_message_preview: None,
            },
        );
        state.boards.insert(
            board,
            BoardView {
                description: None,
                board,
                owner,
                name: "Launch".to_owned(),
                claimants: Vec::new(),
                tags: Vec::new(),
                created: Timestamp::UNIX_EPOCH,
                standalone: true,
                members: Vec::new(),
                everyone: None,
                archived: false,
                canvas: None,
                canvas_present: Some(false),
                deleted_bots: Vec::new(),
            },
        );
        assert!(private_chat(&state, chat));
        assert!(
            !private_chat(&state, group),
            "a Group never reaches the phone"
        );
        assert!(
            !private_chat(&state, board),
            "a Board never reaches the phone"
        );
        assert!(!private_chat(&state, Id::new()));
    }

    fn card_approval(shared: bool, lasting_scope: Option<&str>) -> WaitingCard {
        WaitingCard::Approval {
            source: if shared {
                "Launch · ship it".to_owned()
            } else {
                "Ada".to_owned()
            },
            tag: "#A2".to_owned(),
            tool: "shell".to_owned(),
            summary: "run git status".to_owned(),
            cwd: Some("/work/neha".to_owned()),
            cautions: vec![Caution::NotUndoable],
            lasting_scope: lasting_scope.map(str::to_owned),
            pending: 1,
            single: !shared,
            cross_bot: false,
            shared,
        }
    }

    #[test]
    fn a_board_or_group_approval_always_requires_its_tag() {
        let text = waiting_text(&card_approval(true, Some("以“git”开头的 shell 命令")));
        assert!(text.contains("[Launch · ship it] 审批请求 (#A2)"));
        assert!(text.contains("1 #A2 允许一次"));
        assert!(text.contains("0 #A2 拒绝"));
        assert!(!text.contains("本 Chat"));
        assert!(!text.contains("总是允许"));
        assert!(!text.contains("全部允许"));
        assert!(!text.contains("回复 1 允许一次"));
    }

    #[test]
    fn a_board_or_group_question_shows_its_deterministic_tag() {
        let text = waiting_text(&WaitingCard::Question {
            source: "Launch · ship it".to_owned(),
            tag: Some("#Q1a2b3c4d".to_owned()),
            text: "Which region?".to_owned(),
            options: vec!["EU".to_owned(), "US".to_owned()],
            detail: None,
        });
        assert!(text.contains("[Launch · ship it] 提问 (#Q1a2b3c4d)"));
        assert!(text.contains("回复编号或回答内容 #Q1a2b3c4d；/skip #Q1a2b3c4d 跳过。"));
        assert!(!text.contains("提问（2 个选项）"));
    }

    #[test]
    fn a_merged_batch_lists_every_card_and_one_reply_guide() {
        let text = batch_waiting_text(&[
            BatchCard::Approval {
                source: "Launch · ship it".to_owned(),
                tag: "#A1".to_owned(),
                tool: "shell".to_owned(),
                summary: "run git status".to_owned(),
                cautions: vec![Caution::NotUndoable],
                cross_bot: false,
            },
            BatchCard::Question {
                source: "Team · deploy".to_owned(),
                tag: "#Q1a2b3c4d".to_owned(),
                text: "Which region?".to_owned(),
                cross_bot: false,
            },
            BatchCard::Approval {
                source: "Ada".to_owned(),
                tag: "#A9".to_owned(),
                tool: "write_file".to_owned(),
                summary: "x".repeat(200),
                cautions: Vec::new(),
                cross_bot: true,
            },
        ]);
        assert!(text.starts_with("有 3 条待处理请求："));
        assert!(text.contains("[Launch · ship it] 审批 (#A1) 工具：shell 摘要：run git status"));
        assert!(
            text.contains("注意：不可撤销"),
            "a merged approval keeps its cautions"
        );
        assert!(text.contains("[Team · deploy] 提问 (#Q1a2b3c4d) Which region?"));
        assert!(text.contains("[Ada] 审批 (#A9)"));
        // Long summaries are capped in a batch line.
        assert!(text.chars().count() < 700);
        assert!(text.contains("审批：1 #A1 允许一次，0 #A1 拒绝"));
        assert!(text.contains("审批：1 #A9 允许一次，0 #A9 拒绝"));
        assert!(text.contains("提问：回答内容 #Q1a2b3c4d，或 /skip #Q1a2b3c4d 跳过"));
        assert!(!text.contains("全部允许"));
        assert!(!text.contains("本 Chat"));
    }

    #[test]
    fn a_large_waiting_burst_stays_one_bounded_message() {
        let cards = (0..20)
            .map(|index| BatchCard::Approval {
                source: format!("Board · Task {index}"),
                tag: format!("#A{}", index + 1),
                tool: "shell".to_owned(),
                summary: "run a command".to_owned(),
                cautions: vec![Caution::NotUndoable],
                cross_bot: false,
            })
            .collect::<Vec<_>>();
        let text = batch_waiting_text(&cards);
        assert!(text.starts_with("有 20 条待处理请求（先列前 8 条）："));
        assert!(text.contains("另有 12 项待处理，请发送 /status 查看。"));
        assert!(text.chars().count() <= TERMINAL_FALLBACK_LIMIT);
        assert!(!text.contains("#A9"));
        assert!(text.contains("#A8"));
    }

    struct PermissionFixture {
        state: ReplayState,
        owner: Id,
        post: Id,
        read: Id,
        outsider: Id,
        bot: Id,
        board: Id,
        group: Id,
        board_run: Id,
        board_approval: Id,
        group_run: Id,
        group_approval: Id,
        question_run: Id,
        question: Id,
    }

    fn group_member(
        id: Id,
        role: neha::record::GroupRole,
        bot: bool,
    ) -> crate::state::GroupMemberView {
        crate::state::GroupMemberView {
            member: if bot {
                neha::record::GroupMemberRef::Bot { id }
            } else {
                neha::record::GroupMemberRef::User { id }
            },
            added_by: None,
            role,
            subscription: None,
        }
    }

    fn approval_view(
        approval: Id,
        run: Id,
        chat: Id,
        bot: Id,
        acting: Id,
        summary: &str,
    ) -> crate::state::ApprovalView {
        crate::state::ApprovalView {
            approval,
            run,
            bot,
            computer: Id::new(),
            transfer_from: None,
            chat,
            thread: None,
            subagent_title: None,
            acting,
            action: Id::new(),
            index: 0,
            step: 1,
            call: "call-1".to_owned(),
            tool: "shell".to_owned(),
            arguments: serde_json::json!({"command": "ls"}),
            summary: summary.to_owned(),
            reason: ApprovalReason::Rule,
            ambiguous: false,
            rule: None,
            lasting_scope: Some(ApprovalScope::Shell {
                prefix: "git".to_owned(),
            }),
            lasting_scope_display: Some(ApprovalScope::Shell {
                prefix: "git".to_owned(),
            }),
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            grant_folder: None,
            read_grant_folder: None,
            cwd: Some("/secret/board".to_owned()),
            path_style: Some(neha::folder::PathStyle::Posix),
            ssh_settings: None,
            transfer_from_settings: None,
            ssh_host_key_fingerprint: None,
            cautions: vec![Caution::NotUndoable],
            decided: None,
            expires_at: None,
            review_reason: None,
            outgoing_draft: None,
            decided_outgoing_draft: None,
            expired: false,
            handoff: false,
            seq: Seq::from_i64(1).unwrap(),
        }
    }

    fn permission_fixture() -> PermissionFixture {
        use crate::commands::fixtures::{bot_view, run_view};
        use crate::state::{QuestionView, UserView};
        use neha::record::QuestionInput;
        let owner = Id::new();
        let post = Id::new();
        let read = Id::new();
        let outsider = Id::new();
        let bot = Id::new();
        let board = Id::new();
        let group = Id::new();
        let board_run = Id::new();
        let board_approval = Id::new();
        let group_run = Id::new();
        let group_approval = Id::new();
        let question_run = Id::new();
        let question = Id::new();
        let mut state = State::default();
        let mut cold = ColdSnapshot::default();
        for user in [owner, post, read, outsider] {
            state.users.insert(
                user,
                UserView {
                    id: user,
                    display_name: format!("User {user}"),
                    role: neha::role::Role::Member,
                    authenticator: false,
                },
            );
        }
        let mut bot_view = bot_view();
        bot_view.id = bot;
        bot_view.owner = owner;
        bot_view.name = "Scout".to_owned();
        state.bots.insert(bot, bot_view);
        let members = vec![
            group_member(post, neha::record::GroupRole::Post, false),
            group_member(read, neha::record::GroupRole::Read, false),
            group_member(bot, neha::record::GroupRole::Post, true),
        ];
        state.boards.insert(
            board,
            BoardView {
                description: None,
                board,
                owner,
                name: "Launch".to_owned(),
                claimants: vec![bot],
                tags: Vec::new(),
                created: Timestamp::UNIX_EPOCH,
                standalone: true,
                members: members.clone(),
                everyone: None,
                archived: false,
                canvas: None,
                canvas_present: Some(false),
                deleted_bots: Vec::new(),
            },
        );
        state.groups.insert(
            group,
            GroupView {
                description: None,
                id: group,
                owner,
                name: "Team".to_owned(),
                created: Timestamp::UNIX_EPOCH,
                members,
                everyone: None,
                status: crate::state::ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
                background: None,
                canvas: None,
                canvas_present: None,
                last_message_preview: None,
            },
        );
        for (run, chat, approval) in [
            (board_run, board, Some(board_approval)),
            (group_run, group, Some(group_approval)),
            (question_run, board, None),
        ] {
            let mut view = run_view(None);
            view.id = run;
            view.chat = chat;
            view.bot = bot;
            view.acting = owner;
            view.status = RunStatus::Waiting;
            view.approval = approval;
            view.question = (run == question_run).then_some(question);
            state.runs.insert(run, view);
        }
        cold.approvals.insert(
            board_approval,
            approval_view(
                board_approval,
                board_run,
                board,
                bot,
                owner,
                "shell: cd /secret/board",
            ),
        );
        cold.approvals.insert(
            group_approval,
            approval_view(
                group_approval,
                group_run,
                group,
                bot,
                owner,
                "shell: cd /secret/board",
            ),
        );
        state.questions.insert(
            question,
            QuestionView {
                question,
                message: Id::new(),
                run: question_run,
                chat: board,
                bot,
                acting: owner,
                step: 1,
                index: 0,
                call: "call-q".to_owned(),
                input: QuestionInput {
                    text: "Which region?".to_owned(),
                    options: Some(vec!["EU".to_owned(), "US".to_owned()]),
                    detail: None,
                },
                decision: None,
                answer: None,
                expired: false,
                closed: false,
                expires_at: None,
                seq: Seq::from_i64(2).unwrap(),
            },
        );
        PermissionFixture {
            state: ReplayState::from_snapshot(state, cold),
            owner,
            post,
            read,
            outsider,
            bot,
            board,
            group,
            board_run,
            board_approval,
            group_run,
            group_approval,
            question_run,
            question,
        }
    }

    fn approval_payload(run: Id, chat: Id, bot: Id, acting: Id, approval: Id) -> WaitingPayload {
        WaitingPayload {
            run,
            chat,
            bot,
            acting,
            source: "Launch · ship it".to_owned(),
            card: PendingCard::Approval {
                approval,
                tool: "shell".to_owned(),
                summary: "shell: cd /secret/board".to_owned(),
                cwd: Some("/secret/board".to_owned()),
                cautions: vec![Caution::NotUndoable],
                lasting_scope: Some("以“git”开头的 shell 命令".to_owned()),
            },
        }
    }

    fn question_payload(run: Id, chat: Id, bot: Id, acting: Id, question: Id) -> WaitingPayload {
        WaitingPayload {
            run,
            chat,
            bot,
            acting,
            source: "Launch · ship it".to_owned(),
            card: PendingCard::Question {
                question,
                text: "Which region?".to_owned(),
                options: vec!["EU".to_owned(), "US".to_owned()],
                detail: None,
            },
        }
    }

    #[test]
    fn board_and_group_approvals_reach_only_post_members_and_the_owner() {
        let fixture = permission_fixture();
        let board_payload = approval_payload(
            fixture.board_run,
            fixture.board,
            fixture.bot,
            fixture.owner,
            fixture.board_approval,
        );
        let board = waiting_recipients(&fixture.state, &board_payload)
            .into_iter()
            .collect::<HashSet<_>>();
        assert_eq!(board, HashSet::from([fixture.owner, fixture.post]));
        assert!(!board.contains(&fixture.read));
        assert!(!board.contains(&fixture.outsider));

        let group_payload = approval_payload(
            fixture.group_run,
            fixture.group,
            fixture.bot,
            fixture.owner,
            fixture.group_approval,
        );
        let group = waiting_recipients(&fixture.state, &group_payload)
            .into_iter()
            .collect::<HashSet<_>>();
        assert_eq!(group, HashSet::from([fixture.owner, fixture.post]));
        assert!(!group.contains(&fixture.read));
        assert!(!group.contains(&fixture.outsider));
    }

    #[test]
    fn a_board_question_reaches_post_members_and_hides_from_readers() {
        let fixture = permission_fixture();
        let payload = question_payload(
            fixture.question_run,
            fixture.board,
            fixture.bot,
            fixture.owner,
            fixture.question,
        );
        let recipients = waiting_recipients(&fixture.state, &payload)
            .into_iter()
            .collect::<HashSet<_>>();
        assert_eq!(recipients, HashSet::from([fixture.owner, fixture.post]));
        assert!(!recipients.contains(&fixture.read));
        assert!(!recipients.contains(&fixture.outsider));
    }

    #[test]
    fn an_answered_or_expired_card_drops_from_the_permission_gate() {
        let mut fixture = permission_fixture();
        let payload = approval_payload(
            fixture.board_run,
            fixture.board,
            fixture.bot,
            fixture.owner,
            fixture.board_approval,
        );
        assert!(!waiting_recipients(&fixture.state, &payload).is_empty());
        {
            if let crate::state::Lookup::Loaded(view) = fixture
                .state
                .cold_mut()
                .approval_mut(&fixture.board_approval)
            {
                view.decided = Some(true);
            }
        }
        assert!(waiting_recipients(&fixture.state, &payload).is_empty());
        assert!(
            ready_waiting(
                &fixture.state,
                &payload,
                fixture.owner,
                ContainerKind::Board,
                Some(fixture.bot),
                &card_facts_from_state(&fixture.state, &payload.card),
            )
            .is_none(),
            "a flush drops a card decided while it waited"
        );
        {
            if let crate::state::Lookup::Loaded(view) = fixture
                .state
                .cold_mut()
                .approval_mut(&fixture.board_approval)
            {
                view.decided = None;
                view.expired = true;
            }
        }
        assert!(waiting_recipients(&fixture.state, &payload).is_empty());

        let question = question_payload(
            fixture.question_run,
            fixture.board,
            fixture.bot,
            fixture.owner,
            fixture.question,
        );
        assert!(!waiting_recipients(&fixture.state, &question).is_empty());
        fixture
            .state
            .questions
            .get_mut(&fixture.question)
            .unwrap()
            .decision = Some(neha::record::QuestionDecision::Skipped);
        assert!(waiting_recipients(&fixture.state, &question).is_empty());
        assert!(
            ready_waiting(
                &fixture.state,
                &question,
                fixture.owner,
                ContainerKind::Board,
                Some(fixture.bot),
                &card_facts_from_state(&fixture.state, &question.card),
            )
            .is_none()
        );
    }

    #[test]
    fn another_readers_board_card_hides_the_local_path_and_never_offers_always() {
        let fixture = permission_fixture();
        let payload = approval_payload(
            fixture.board_run,
            fixture.board,
            fixture.bot,
            fixture.owner,
            fixture.board_approval,
        );
        let post_card = ready_waiting(
            &fixture.state,
            &payload,
            fixture.post,
            ContainerKind::Board,
            Some(fixture.bot),
            &card_facts_from_state(&fixture.state, &payload.card),
        )
        .expect("a Post member is a recipient");
        let PendingCard::Approval {
            summary,
            cwd,
            lasting_scope,
            ..
        } = post_card.card
        else {
            panic!("an approval card");
        };
        assert!(!summary.contains("/secret/board"));
        assert_eq!(summary, "shell: ls");
        assert_eq!(cwd, None);
        assert_eq!(lasting_scope, None);

        let owner_card = ready_waiting(
            &fixture.state,
            &payload,
            fixture.owner,
            ContainerKind::Board,
            Some(fixture.bot),
            &card_facts_from_state(&fixture.state, &payload.card),
        )
        .expect("the owner is a recipient");
        let PendingCard::Approval { lasting_scope, .. } = owner_card.card else {
            panic!("an approval card");
        };
        assert_eq!(
            lasting_scope, None,
            "a Board card never offers a lasting answer"
        );
    }

    #[test]
    fn credential_and_takeover_cards_never_extend_to_shared_containers() {
        let fixture = permission_fixture();
        for (chat, run) in [
            (fixture.board, fixture.board_run),
            (fixture.group, fixture.group_run),
        ] {
            let credential = WaitingPayload {
                run,
                chat,
                bot: fixture.bot,
                acting: fixture.owner,
                source: String::new(),
                card: PendingCard::Credential {
                    request: Id::new(),
                    label: "Deploy key".to_owned(),
                    purpose: "release".to_owned(),
                },
            };
            assert!(waiting_recipients(&fixture.state, &credential).is_empty());
            let takeover = WaitingPayload {
                run,
                chat,
                bot: fixture.bot,
                acting: fixture.owner,
                source: String::new(),
                card: PendingCard::Takeover {
                    request: Id::new(),
                    text: "Sign in".to_owned(),
                },
            };
            assert!(waiting_recipients(&fixture.state, &takeover).is_empty());
        }
    }

    #[test]
    fn a_chat_card_reaches_only_its_acting_user() {
        use crate::commands::fixtures::{bot_view, run_view};
        let owner = Id::new();
        let other = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let question = Id::new();
        let mut state = ReplayState::default();
        for user in [owner, other] {
            state.users.insert(
                user,
                crate::state::UserView {
                    id: user,
                    display_name: format!("User {user}"),
                    role: neha::role::Role::Member,
                    authenticator: false,
                },
            );
        }
        let mut bot_view = bot_view();
        bot_view.id = bot;
        bot_view.owner = owner;
        state.bots.insert(bot, bot_view);
        state.chats.insert(
            chat,
            ChatView {
                id: chat,
                owner,
                bot,
                status: crate::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
            },
        );
        let mut view = run_view(None);
        view.id = run;
        view.chat = chat;
        view.bot = bot;
        view.acting = owner;
        view.status = RunStatus::Waiting;
        view.question = Some(question);
        state.runs.insert(run, view);
        state.questions.insert(
            question,
            crate::state::QuestionView {
                question,
                message: Id::new(),
                run,
                chat,
                bot,
                acting: owner,
                step: 1,
                index: 0,
                call: "call-q".to_owned(),
                input: neha::record::QuestionInput {
                    text: "Approve?".to_owned(),
                    options: None,
                    detail: None,
                },
                decision: None,
                answer: None,
                expired: false,
                closed: false,
                expires_at: None,
                seq: Seq::from_i64(3).unwrap(),
            },
        );
        let payload = question_payload(run, chat, bot, owner, question);
        assert_eq!(waiting_recipients(&state, &payload), vec![owner]);
    }

    #[test]
    fn a_terminal_result_text_names_the_outcome_and_reason() {
        let entry = |outcome, reason: Option<&str>| TerminalEntry {
            board: Id::new(),
            board_name: "Launch".to_owned(),
            task: Id::new(),
            title: "Ship v1".to_owned(),
            outcome,
            reason: reason.map(str::to_owned),
            bot: None,
            transition_seq: 0,
        };
        assert_eq!(
            terminal_single_text(&entry(TerminalOutcome::Completed, None)),
            "「完成」Launch · Ship v1"
        );
        assert_eq!(
            terminal_single_text(&entry(TerminalOutcome::Failed, Some("tests failed"))),
            "「失败」Launch · Ship v1：tests failed"
        );
        assert_eq!(
            terminal_single_text(&entry(TerminalOutcome::Failed, None)),
            "「失败」Launch · Ship v1"
        );
    }

    #[test]
    fn the_terminal_assist_input_carries_only_redacted_task_fields() {
        let entries = vec![
            TerminalEntry {
                board: Id::new(),
                board_name: "Launch".to_owned(),
                task: Id::new(),
                title: "Ship v1".to_owned(),
                outcome: TerminalOutcome::Completed,
                reason: None,
                bot: None,
                transition_seq: 0,
            },
            TerminalEntry {
                board: Id::new(),
                board_name: "Launch".to_owned(),
                task: Id::new(),
                title: "Ship v2".to_owned(),
                outcome: TerminalOutcome::Failed,
                reason: Some("tests failed".to_owned()),
                bot: None,
                transition_seq: 0,
            },
        ];
        let input: serde_json::Value =
            serde_json::from_str(&terminal_assist_input(&entries)).unwrap();
        let items = input.as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["board"], "Launch");
        assert_eq!(items[0]["task"], "Ship v1");
        assert_eq!(items[0]["state"], "completed");
        assert!(items[0].get("reason").is_none());
        assert_eq!(items[1]["state"], "failed");
        assert!(
            items[1].get("reason").is_none(),
            "a free-text failure reason never reaches the assist Model"
        );
        assert!(!input.to_string().contains("tests failed"));
        for item in items {
            let keys = item
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<HashSet<_>>();
            assert!(
                keys.iter()
                    .all(|key| matches!(key.as_str(), "board" | "task" | "state"))
            );
        }
    }

    #[test]
    fn a_merged_summary_is_attributed_only_when_one_bot_owns_every_entry() {
        let entry = |bot: Option<Id>| TerminalEntry {
            board: Id::new(),
            board_name: "Launch".to_owned(),
            task: Id::new(),
            title: "Ship v1".to_owned(),
            outcome: TerminalOutcome::Completed,
            reason: None,
            bot,
            transition_seq: 0,
        };
        let first = Id::new();
        let second = Id::new();
        assert_eq!(
            terminal_attribution_bot(&[entry(Some(first)), entry(Some(first))]),
            Some(first),
            "one Bot owns every named entry"
        );
        assert_eq!(
            terminal_attribution_bot(&[entry(Some(first)), entry(Some(second))]),
            None,
            "a mixed batch keeps the default attribution"
        );
        assert_eq!(terminal_attribution_bot(&[entry(None), entry(None)]), None);
        assert_eq!(
            terminal_attribution_bot(&[entry(Some(first)), entry(None)]),
            None,
            "an entry with an unknown Bot keeps the default attribution"
        );
    }

    #[test]
    fn a_generated_terminal_summary_must_be_plain_and_short() {
        assert_eq!(
            valid_terminal_summary("  看板任务都已完成。 "),
            Some("看板任务都已完成。".to_owned())
        );
        assert_eq!(valid_terminal_summary("   "), None);
        assert_eq!(valid_terminal_summary("```\ncode\n```"), None);
        assert_eq!(valid_terminal_summary(&"字".repeat(501)), None);
        assert!(valid_terminal_summary(&"字".repeat(500)).is_some());
    }

    #[test]
    fn a_merged_terminal_batch_uses_a_valid_summary_or_the_fallback_list() {
        let entries = vec![
            TerminalEntry {
                board: Id::new(),
                board_name: "Launch".to_owned(),
                task: Id::new(),
                title: "Ship v1".to_owned(),
                outcome: TerminalOutcome::Completed,
                reason: None,
                bot: None,
                transition_seq: 0,
            },
            TerminalEntry {
                board: Id::new(),
                board_name: "Ops".to_owned(),
                task: Id::new(),
                title: "Rotate key".to_owned(),
                outcome: TerminalOutcome::Failed,
                reason: Some("denied".to_owned()),
                bot: None,
                transition_seq: 0,
            },
        ];
        assert_eq!(
            terminal_summary_result(Some("两个看板任务已有结果。"), &entries),
            "两个看板任务已有结果。"
        );
        let fallback = "Launch：Ship v1（完成）\nOps：Rotate key（失败）";
        assert_eq!(terminal_summary_result(None, &entries), fallback);
        assert_eq!(terminal_summary_result(Some(""), &entries), fallback);
        assert_eq!(
            terminal_summary_result(Some("```\ncode\n```"), &entries),
            fallback
        );
    }

    #[test]
    fn the_terminal_fallback_groups_by_board_and_stays_bounded() {
        let entries = vec![
            TerminalEntry {
                board: Id::new(),
                board_name: "Launch".to_owned(),
                task: Id::new(),
                title: "Ship v1".to_owned(),
                outcome: TerminalOutcome::Completed,
                reason: None,
                bot: None,
                transition_seq: 0,
            },
            TerminalEntry {
                board: Id::new(),
                board_name: "Ops".to_owned(),
                task: Id::new(),
                title: "Rotate key".to_owned(),
                outcome: TerminalOutcome::Failed,
                reason: Some("denied".to_owned()),
                bot: None,
                transition_seq: 0,
            },
            TerminalEntry {
                board: Id::new(),
                board_name: "Launch".to_owned(),
                task: Id::new(),
                title: "Ship v2".to_owned(),
                outcome: TerminalOutcome::Failed,
                reason: None,
                bot: None,
                transition_seq: 0,
            },
        ];
        let text = terminal_fallback_text(&entries);
        assert_eq!(
            text,
            "Launch：Ship v1（完成）\nLaunch：Ship v2（失败）\nOps：Rotate key（失败）"
        );
        let many = (0..300)
            .map(|index| TerminalEntry {
                board: Id::new(),
                board_name: "Launch".to_owned(),
                task: Id::new(),
                title: format!("Task {index} {}", "x".repeat(20)),
                outcome: TerminalOutcome::Completed,
                reason: None,
                bot: None,
                transition_seq: 0,
            })
            .collect::<Vec<_>>();
        let bounded = terminal_fallback_text(&many);
        assert!(bounded.chars().count() <= TERMINAL_FALLBACK_LIMIT);
        assert!(
            bounded.contains("另有 ") && bounded.contains(" 项未列出"),
            "the fallback tells the User how many Tasks it could not list"
        );
    }

    #[test]
    fn a_window_reminder_is_due_only_in_the_last_two_hours() {
        let last = 1_000_000_000_000_i64;
        let deadline = last + PROACTIVE_WINDOW_US;
        assert!(!keepalive_window_due(
            deadline - 150 * 60 * 1_000_000 - 1,
            Some(last)
        ));
        assert!(keepalive_window_due(
            deadline - 150 * 60 * 1_000_000,
            Some(last)
        ));
        assert!(keepalive_window_due(
            deadline - 90 * 60 * 1_000_000,
            Some(last)
        ));
        assert!(!keepalive_window_due(
            deadline - 90 * 60 * 1_000_000 + 1,
            Some(last)
        ));
        assert!(!keepalive_window_due(deadline + 1, Some(last)));
        assert!(!keepalive_window_due(last, None));
        let text = KEEPALIVE_TEXT;
        assert!(text.contains("约 2 小时"));
        assert!(text.contains("回复任意消息"));
        assert!(!text.contains('!'));
        assert!(!text.contains('！'));
    }

    #[test]
    fn viewed_boards_and_muted_boards_drop_from_a_terminal_batch() {
        let fixture = permission_fixture();
        let clock = crate::presence::ManualClock::default();
        let presence = crate::presence::Presence::with_clock(Box::new(clock));
        let connection = Id::new();
        presence.connect(fixture.owner, Id::new(), connection, None);
        let board_task = Id::new();
        let group_task = Id::new();
        let transition = 7_i64;
        let mut state = fixture.state;
        for (task, group) in [(board_task, fixture.board), (group_task, fixture.group)] {
            state.tasks.insert(
                task,
                crate::state::TaskView {
                    task,
                    group,
                    root_message: Id::new(),
                    thread: Id::new(),
                    owner: fixture.owner,
                    assignee: None,
                    tags: Vec::new(),
                    needs: Vec::new(),
                    state: TaskState::Completed,
                    active_run: None,
                    claimed_by: None,
                    created: Timestamp::UNIX_EPOCH,
                    // A later non-state edit advances changed_seq; the notice
                    // must still follow the Task's current terminal state.
                    changed_seq: Seq::from_i64(transition + 1).unwrap(),
                },
            );
        }
        let entry = |board: Id, board_name: &str, task: Id| TerminalEntry {
            board,
            board_name: board_name.to_owned(),
            task,
            title: "Ship".to_owned(),
            outcome: TerminalOutcome::Completed,
            reason: None,
            bot: Some(fixture.bot),
            transition_seq: transition,
        };
        let entries = || {
            vec![
                entry(fixture.board, "Launch", board_task),
                entry(fixture.group, "Team", group_task),
            ]
        };
        // Viewing a Board suppresses every entry of that Board.
        presence.report(fixture.owner, connection, true, Some(fixture.board));
        let live = live_terminal_entries(&state, &presence, fixture.owner, entries());
        assert_eq!(
            live.iter().map(|entry| entry.board).collect::<Vec<_>>(),
            vec![fixture.group]
        );

        // A Board mute suppresses its entries even without a viewing lease.
        presence.report(fixture.owner, connection, false, None);
        let mut muted = state;
        muted.notification_mutes.insert(
            (
                fixture.owner,
                NotificationScope::Board {
                    board: fixture.board,
                },
            ),
            true,
        );
        let live = live_terminal_entries(&muted, &presence, fixture.owner, entries());
        assert_eq!(
            live.iter().map(|entry| entry.board).collect::<Vec<_>>(),
            vec![fixture.group]
        );
    }

    #[test]
    fn a_completed_task_keeps_its_notice_after_a_non_state_edit_and_uses_the_latest_transition() {
        let fixture = permission_fixture();
        let mut state = fixture.state;
        let task = Id::new();
        state.tasks.insert(
            task,
            crate::state::TaskView {
                task,
                group: fixture.board,
                root_message: Id::new(),
                thread: Id::new(),
                owner: fixture.owner,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                state: TaskState::Completed,
                active_run: None,
                claimed_by: None,
                created: Timestamp::UNIX_EPOCH,
                changed_seq: Seq::from_i64(50).unwrap(),
            },
        );
        let presence = crate::presence::Presence::default();
        let entry = |transition_seq: i64| TerminalEntry {
            board: fixture.board,
            board_name: "Launch".to_owned(),
            task,
            title: "Ship".to_owned(),
            outcome: TerminalOutcome::Completed,
            reason: None,
            bot: Some(fixture.bot),
            transition_seq,
        };
        // changed_seq is 50 while the completion is 7: a title/tag edit after
        // completion must not suppress the notice.
        assert_eq!(
            live_terminal_entries(&state, &presence, fixture.owner, vec![entry(7)]).len(),
            1
        );
        // If the Task completed twice, only the newest terminal transition is
        // reported.
        let live =
            live_terminal_entries(&state, &presence, fixture.owner, vec![entry(7), entry(10)]);
        assert_eq!(
            live.iter()
                .map(|entry| entry.transition_seq)
                .collect::<Vec<_>>(),
            vec![10]
        );
        // A reopened Task suppresses both stale terminal transitions.
        state.tasks.get_mut(&task).unwrap().state = TaskState::Claimed;
        assert!(
            live_terminal_entries(&state, &presence, fixture.owner, vec![entry(7), entry(10)],)
                .is_empty()
        );
    }

    #[test]
    fn a_reminder_is_sent_once_per_twenty_four_hour_window() {
        let connection = Id::new();
        let last = 42;
        let mut reminded = HashMap::new();
        assert!(!keepalive_already_reminded(&reminded, connection, last));
        reminded.insert(connection, last);
        assert!(keepalive_already_reminded(&reminded, connection, last));
        // A new inbound Message starts a new window and may remind again.
        assert!(!keepalive_already_reminded(&reminded, connection, last + 1));
        // A different connection is independent.
        assert!(!keepalive_already_reminded(&reminded, Id::new(), last));
    }

    #[test]
    fn a_reminder_needs_the_users_own_active_or_scheduled_work() {
        let fixture = permission_fixture();
        let now = 1_700_000_000_000_000;
        assert!(keepalive_has_work(&fixture.state, fixture.owner, now));
        assert!(!keepalive_has_work(&fixture.state, fixture.outsider, now));
    }

    #[test]
    fn a_reminder_needs_an_active_run_or_an_upcoming_schedule() {
        let now = 1_000_000_000;
        assert!(keepalive_run_qualifies(
            RunStatus::Running,
            Some(now - LONG_RUN_US - 1),
            false,
            now
        ));
        assert!(!keepalive_run_qualifies(
            RunStatus::Running,
            Some(now - LONG_RUN_US),
            false,
            now
        ));
        assert!(keepalive_run_qualifies(
            RunStatus::Queued,
            Some(now),
            true,
            now
        ));
        assert!(keepalive_run_qualifies(
            RunStatus::Waiting,
            Some(now),
            true,
            now
        ));
        assert!(!keepalive_run_qualifies(
            RunStatus::Succeeded,
            Some(now - LONG_RUN_US - 1),
            true,
            now
        ));
        assert!(keepalive_schedule_qualifies(
            true,
            false,
            false,
            true,
            Some(now),
            now
        ));
        assert!(keepalive_schedule_qualifies(
            true,
            false,
            false,
            true,
            Some(now + PROACTIVE_WINDOW_US),
            now
        ));
        assert!(!keepalive_schedule_qualifies(
            true,
            false,
            false,
            true,
            Some(now - 1),
            now
        ));
        assert!(!keepalive_schedule_qualifies(
            true,
            false,
            false,
            true,
            Some(now + PROACTIVE_WINDOW_US + 1),
            now
        ));
        assert!(!keepalive_schedule_qualifies(
            true,
            true,
            false,
            true,
            Some(now),
            now
        ));
        assert!(!keepalive_schedule_qualifies(
            true,
            false,
            true,
            true,
            Some(now),
            now
        ));
        assert!(!keepalive_schedule_qualifies(
            true,
            false,
            false,
            false,
            Some(now),
            now
        ));
        assert!(!keepalive_schedule_qualifies(
            false,
            false,
            false,
            true,
            Some(now),
            now
        ));
    }

    #[test]
    fn a_html_page_summary_strips_tags_scripts_and_styles() {
        let html = "<html><head><style>body { color: red; }</style>\
            <script>alert('x')</script></head>\
            <body><h1>Deploy &amp; report</h1><p>All   green   today.</p>\
            <!-- secret comment --></body></html>";
        assert_eq!(
            html_summary(html, 80),
            Some("Deploy & report All green today.".to_owned())
        );
        assert!(!html_summary(html, 80).unwrap().contains("alert"));
        assert!(!html_summary(html, 80).unwrap().contains("color"));
        assert!(!html_summary(html, 80).unwrap().contains("secret"));
        assert_eq!(html_summary("<style>only style</style>", 80), None);
        // A closing `</script>` tag never starts a second script scan that
        // would swallow every word after the script body.
        assert_eq!(
            html_summary("<p>before</p><script>alert(1)</script><p>after</p>", 80),
            Some("before after".to_owned())
        );
        let long = format!("<p>{}</p>", "字".repeat(100));
        assert_eq!(html_summary(&long, 80).unwrap().chars().count(), 80);
    }

    #[test]
    fn a_page_link_and_fallback_line_name_the_title_and_version() {
        let page = FinishedRunPage {
            page: Id::from_deterministic(1, &[b"page"]),
            title: "Weekly report".to_owned(),
            version: 3,
        };
        let link = page_link_text("https://neha.example.com/", &page);
        assert!(link.starts_with("页面：Weekly report\nhttps://neha.example.com/api/pages/"));
        assert!(link.ends_with("/content?v=3"));
        assert_eq!(
            page_fallback_text("Weekly report", Some("All green")),
            "已生成页面：Weekly report（All green），请打开 Neha 客户端查看。"
        );
        assert_eq!(
            page_fallback_text("Weekly report", None),
            "已生成页面：Weekly report，请打开 Neha 客户端查看。"
        );
    }

    #[test]
    fn only_a_page_card_yields_a_page_reference() {
        let page = Id::new();
        let message = |kind: &str, input| MessageView {
            id: Id::new(),
            chat: Id::new(),
            author: neha::record::Author::Bot(Id::new()),
            acting: Some(Id::new()),
            text: String::new(),
            file: None,
            files: Vec::new(),
            card: Some(neha::record::CardData {
                kind: kind.to_owned(),
                file: None,
                input: Some(input),
                result: None,
                csp: None,
                server: None,
                permissions: None,
                question: None,
                task: None,
            }),
            app_context: Vec::new(),
            at: Timestamp::UNIX_EPOCH,
            seq: Seq::from_i64(1).unwrap(),
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: None,
            reply_to: None,
            handoff: None,
            compacted: None,
            compacted_summary: None,
            run_summary: None,
            automation: None,
        };
        assert_eq!(
            page_card_reference(&message(
                PAGE_CARD_KIND,
                serde_json::json!({"page": page, "version": 4})
            )),
            Some(PageCardReference { page, version: 4 })
        );
        assert_eq!(
            page_card_reference(&message("app", serde_json::json!({"x": 1}))),
            None
        );
        assert_eq!(
            page_card_reference(&message(PAGE_CARD_KIND, serde_json::json!({"page": page}))),
            None
        );
    }

    #[test]
    fn an_action_card_renders_a_hosted_link_or_an_honest_local_hint() {
        let models = ActionTarget::Settings {
            section: SettingsSection::Models,
            add: false,
        };
        assert_eq!(
            action_delivery_text(Some("https://neha.example.com/"), &models),
            "点开可在 Neha 中打开对应入口：https://neha.example.com/?action=settings%3Amodels"
        );
        assert_eq!(
            action_guidance_text(&models),
            "请在电脑上的 Neha 中打开「设置 → 模型」"
        );
        assert_eq!(
            action_delivery_text(None, &models),
            "请在电脑上的 Neha 中打开「设置 → 模型」",
            "without a public HTTPS origin the phone never claims a direct link"
        );
        assert_eq!(
            action_guidance_text(&ActionTarget::Settings {
                section: SettingsSection::Computers,
                add: true,
            }),
            "请在电脑上的 Neha 中打开「设置 → 个人电脑 → 添加电脑」"
        );
        assert_eq!(
            action_guidance_text(&ActionTarget::Settings {
                section: SettingsSection::Account,
                add: false,
            }),
            "请在电脑上的 Neha 中打开「设置 → 账号与安全」"
        );
        assert_eq!(
            action_guidance_text(&ActionTarget::RemoteAccess),
            "请在电脑上的 Neha 桌面端中打开「远程访问」设置"
        );
        assert_eq!(
            action_guidance_text(&ActionTarget::PluginsTab {
                tab: PluginsTab::Discover,
            }),
            "请在电脑上的 Neha 中打开「插件 → 发现」"
        );
        assert_eq!(
            action_guidance_text(&ActionTarget::Plugin {
                plugin: "linear".to_owned(),
            }),
            "请在电脑上的 Neha 中打开「插件 → linear」"
        );
        assert_eq!(
            action_guidance_text(&ActionTarget::Automations),
            "请在电脑上的 Neha 中打开「自动化」"
        );
        let board = Id::new();
        let group = Id::new();
        assert!(
            action_guidance_text(&ActionTarget::Board {
                board_id: board,
                open: BoardOpen::Share,
            })
            .contains("看板设置")
        );
        assert!(
            action_guidance_text(&ActionTarget::Group {
                group_id: group,
                open: GroupOpen::Members,
            })
            .contains("成员")
        );
        let link = action_link_text(
            "https://origin.example/",
            &ActionTarget::Board {
                board_id: board,
                open: BoardOpen::Share,
            },
        );
        assert!(
            link.contains(&format!(
                "https://origin.example/?action=board%3A{board}%3Ashare"
            )),
            "{link}"
        );
        let plugin = action_link_text(
            "https://origin.example",
            &ActionTarget::Plugin {
                plugin: "linear".to_owned(),
            },
        );
        assert!(plugin.ends_with("/?action=plugin%3Alinear"), "{plugin}");
    }

    #[test]
    fn an_invitation_link_is_sent_once_and_formats_without_extra_fields() {
        let invitation = Id::new();
        let mut delivery = ResultDelivery {
            origin: None,
            acting: Id::new(),
            bot: Id::new(),
            chat: Id::new(),
            long_run: false,
            automation: false,
            text: String::new(),
            file: None,
            page: None,
            invitation: Some(invitation),
        };
        assert_eq!(take_invitation_id(&mut delivery), Some(invitation));
        assert_eq!(
            take_invitation_id(&mut delivery),
            None,
            "one finished Run's delivery sends its invitation link at most once"
        );
        assert_eq!(
            invitation_delivery_text("https://neha.example/space-invite#secret"),
            "空间邀请链接：https://neha.example/space-invite#secret"
        );
    }

    /// A minimal directory seam returning one fixed invitation link.
    struct LinkDirectory {
        url: String,
    }

    impl crate::seam::SpaceDirectory for LinkDirectory {
        fn space_members<'a>(
            &'a self,
            _space_id: &'a str,
            _caller_session: Id,
        ) -> crate::seam::BoxFuture<
            'a,
            Result<
                Vec<neha_space_api::directory::SpaceDirectoryMember>,
                crate::seam::SpaceDirectoryError,
            >,
        > {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn remove_impact<'a>(
            &'a self,
            _space_id: &'a str,
            _caller_session: Id,
            _local_user_id: Id,
        ) -> crate::seam::BoxFuture<
            'a,
            Result<neha_space_api::directory::DepartureImpact, crate::seam::SpaceDirectoryError>,
        > {
            Box::pin(async { Err(crate::seam::SpaceDirectoryError::not_found("unused")) })
        }

        fn remove_member<'a>(
            &'a self,
            _space_id: &'a str,
            _caller_session: Id,
            _local_user_id: Id,
        ) -> crate::seam::BoxFuture<'a, Result<(), crate::seam::SpaceDirectoryError>> {
            Box::pin(async { Ok(()) })
        }

        fn leave_impact<'a>(
            &'a self,
            _space_id: &'a str,
            _caller_session: Id,
        ) -> crate::seam::BoxFuture<
            'a,
            Result<neha_space_api::directory::DepartureImpact, crate::seam::SpaceDirectoryError>,
        > {
            Box::pin(async { Err(crate::seam::SpaceDirectoryError::not_found("unused")) })
        }

        fn leave_space<'a>(
            &'a self,
            _space_id: &'a str,
            _caller_session: Id,
        ) -> crate::seam::BoxFuture<'a, Result<(), crate::seam::SpaceDirectoryError>> {
            Box::pin(async { Ok(()) })
        }

        fn invitations<'a>(
            &'a self,
            _space_id: &'a str,
            _caller_session: Id,
        ) -> crate::seam::BoxFuture<
            'a,
            Result<
                Vec<neha_space_api::directory::SpaceDirectoryInvitation>,
                crate::seam::SpaceDirectoryError,
            >,
        > {
            Box::pin(async { Ok(Vec::new()) })
        }

        #[allow(clippy::too_many_arguments)]
        fn create_invitation<'a>(
            &'a self,
            _space_id: &'a str,
            _caller_session: Id,
            _label: Option<&'a str>,
            _max_uses: u32,
            _recipient: Option<&'a str>,
            _landing_kind: Option<&'a str>,
            _landing_id: Option<Id>,
            _request_id: Option<&'a str>,
        ) -> crate::seam::BoxFuture<
            'a,
            Result<
                neha_space_api::directory::SpaceDirectoryInvitationCreated,
                crate::seam::SpaceDirectoryError,
            >,
        > {
            Box::pin(async { Err(crate::seam::SpaceDirectoryError::not_found("unused")) })
        }

        fn invitation_url_for_subject<'a>(
            &'a self,
            _space_id: &'a str,
            _caller_subject: &'a str,
            _invitation_id: Id,
        ) -> crate::seam::BoxFuture<'a, Result<String, crate::seam::SpaceDirectoryError>> {
            let url = self.url.clone();
            Box::pin(async move {
                if _caller_subject == "subject-1" {
                    Ok(url)
                } else {
                    Err(crate::seam::SpaceDirectoryError::forbidden(
                        "unexpected subject",
                    ))
                }
            })
        }

        fn revoke_invitation<'a>(
            &'a self,
            _space_id: &'a str,
            _caller_session: Id,
            _invitation_id: Id,
        ) -> crate::seam::BoxFuture<'a, Result<(), crate::seam::SpaceDirectoryError>> {
            Box::pin(async { Ok(()) })
        }

        fn sync_record_directory<'a>(
            &'a self,
            _space_id: &'a str,
        ) -> crate::seam::BoxFuture<'a, Result<(), crate::seam::SpaceDirectoryError>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn an_invitation_url_resolves_through_the_acting_subject() {
        use neha::role::Role;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let identity = crate::identity::Identity::open(&home).await.unwrap();
        let account = identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "subject-1",
                "Ada",
                Role::Owner,
            )
            .await
            .unwrap();
        let directory_seam = LinkDirectory {
            url: "https://neha.example/space-invite#secret".to_owned(),
        };
        let invitation = Id::new();
        assert_eq!(
            resolve_invitation_url(
                &identity,
                &directory_seam,
                "space-1",
                account.id,
                invitation,
            )
            .await
            .as_deref(),
            Some("https://neha.example/space-invite#secret")
        );
        assert!(
            resolve_invitation_url(&identity, &directory_seam, "space-1", Id::new(), invitation,)
                .await
                .is_none(),
            "an acting User with no delegated subject resolves no link"
        );
    }
}
