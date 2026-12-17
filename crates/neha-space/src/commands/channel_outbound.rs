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

use neha::id::Id;
use neha::record::{
    ApprovalReason, ApprovalRequested, ApprovalScope, Caution, Event, EventKind, NotificationScope,
    QuestionRequested, RunFinished, RunOrigin, RunStatus, RunWaitReason, RunWaiting,
    VaultRequested,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_channel::{ChannelError, MediaKind, OutboundMedia};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::task::JoinHandle;

use crate::blobs::BlobStream;
use crate::channel::service::{ChannelConnection, ChannelStatus, SyncMode};
use crate::channel::{LONG_RUN_US, TYPING_INTERVAL, now_micros};
use crate::error::ApiError;
use crate::presence::NoticeKind;
use crate::server::SpaceServer;
use crate::state::FileView;

/// The largest File body one channel message carries.
const MAX_MEDIA_BYTES: u64 = 32 * 1024 * 1024;
/// The longest failure excerpt a channel message carries.
const ERROR_TEXT_LIMIT: usize = 500;
/// The longest approval summary a channel card carries.
const SUMMARY_TEXT_LIMIT: usize = 500;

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
    tokio::spawn(async move {
        let mut receiver = server.events.subscribe();
        catch_up(&server, &mut cursor).await;
        let mut typing = TypingState::default();
        let mut heartbeat = tokio::time::interval(TYPING_INTERVAL);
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
                            catch_up(&server, &mut cursor).await;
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
                        process_batch(&server, batch, &mut cursor).await;
                        if recover {
                            catch_up(&server, &mut cursor).await;
                        }
                    }
                    Err(RecvError::Lagged(_)) => catch_up(&server, &mut cursor).await,
                    Err(RecvError::Closed) => break,
                },
                _ = heartbeat.tick() => typing_tick(&server, &mut typing).await,
            }
        }
    })
}

async fn process_batch(server: &Arc<SpaceServer>, events: Vec<Event>, cursor: &mut Seq) {
    let Some(last) = events.last().map(|event| event.seq) else {
        return;
    };
    if last <= *cursor {
        return;
    }
    *cursor = last;
    for event in &events {
        deliver_event(server, event).await;
    }
}

async fn catch_up(server: &Arc<SpaceServer>, cursor: &mut Seq) {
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
            process_batch(server, page.events, cursor).await;
        }
        if page.next <= before {
            return;
        }
        *cursor = page.next;
    }
}

async fn deliver_event(server: &Arc<SpaceServer>, event: &Event) {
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
            let _ = deliver_waiting(server, event).await;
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
        /// The Bot's display name.
        bot_name: String,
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
    },
    /// A Question with its optional numbered choices and supporting detail.
    Question {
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
            bot_name,
            tag,
            tool,
            summary,
            cwd,
            cautions,
            lasting_scope,
            pending,
            single,
            cross_bot,
        } => {
            let mut out = format!("[{bot_name}] 审批请求 ({tag})");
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
            if *cross_bot || !*single {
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
            text,
            options,
            detail,
        } => {
            let mut out = String::new();
            if options.is_empty() {
                out.push_str("提问\n");
                out.push_str(text.trim());
                if let Some(detail) = detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                {
                    out.push_str(&format!("\n说明：{detail}"));
                }
                out.push_str("\n回复文字；/skip 跳过。");
            } else {
                out.push_str(&format!("提问（{} 个选项）\n", options.len()));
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
                out.push_str("回复编号或文字；/skip 跳过。");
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

/// Words one approval caution as the User reads it, mirroring the client.
fn caution_text(caution: Caution) -> &'static str {
    match caution {
        Caution::NotUndoable => "此操作无法撤销",
        Caution::ChangesSecurity => "这会更改登录或安全设置",
        Caution::SharesData => "这会把数据发到这个聊天之外",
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
    let Some(run) = finished_run(server, data).await else {
        return;
    };
    let Some(connection_id) = reply_connection_id(
        origin,
        server
            .channels
            .connection_for(run.acting)
            .map(|connection| (connection.id, connection.target_bot_id)),
        run.bot,
    ) else {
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
    // The refresh may have observed a target change made while the earlier
    // lookup was in flight. Re-check the refreshed row, not the stale one.
    if origin.is_none() && connection.target_bot_id != Some(run.bot) {
        return;
    }
    let suppressed = server
        .presence
        .suppresses(run.acting, NoticeKind::Result, run.chat);
    let muted = server.state.read().is_ok_and(|state| {
        state.notification_muted(
            run.acting,
            NotificationScope::Bot { bot: run.bot },
            Some(run.bot),
        )
    });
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
    let text = if connection.target_bot_id != Some(run.bot) {
        format!(
            "{}{text}",
            cross_bot_prefix(bot_display_name(server, run.bot).as_deref())
        )
    } else {
        text
    };
    if let Err(error) = send_text(server, &connection, &text).await {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "result",
            error = %error,
            "a finished Run result could not be sent"
        );
        return;
    }
    tracing::debug!(
        target: "neha::channel",
        event = "channel.delivery_sent",
        notice = "result",
        "a finished Run result reached the phone"
    );
    if let Some(file) = run.reply_file {
        deliver_file(server, &connection, &file).await;
    }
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
async fn finished_run(server: &SpaceServer, data: &RunFinished) -> Option<FinishedRun> {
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
    Some(FinishedRun {
        chat: run.chat,
        bot: run.bot,
        acting: run.acting,
        started_at: run.started_at,
        automation: run.origin == RunOrigin::StandingWork || run.standing_work.is_some(),
        reply_text: message.map(|message| message.text),
        reply_file,
    })
}

/// Sends one Reply File after its text, if the channel can carry it.
///
/// A File larger than the channel's limit leaves the text in place and sends a
/// short hint instead. A media failure never rolls the text back.
async fn deliver_file(server: &Arc<SpaceServer>, connection: &ChannelConnection, file: &FileView) {
    if !server.channels.enabled()
        || matches!(
            connection.status,
            ChannelStatus::ReauthRequired | ChannelStatus::Disabled
        )
    {
        return;
    }
    if file.size > MAX_MEDIA_BYTES {
        let hint = format!("文件「{}」超过 32 MiB，请打开 Neha 客户端查看。", file.name);
        let _ = send_text(server, connection, &hint).await;
        return;
    }
    let bytes = match read_file(server, &file.sha256, file.size).await {
        FileBody::Bytes(bytes) => bytes,
        FileBody::TooLarge => {
            let hint = format!("文件「{}」超过 32 MiB，请打开 Neha 客户端查看。", file.name);
            let _ = send_text(server, connection, &hint).await;
            return;
        }
        FileBody::Failed => return,
    };
    if connection.last_context_token.trim().is_empty() {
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
    let Ok(client) = server.channels.client(connection) else {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "file",
            error_kind = "token",
            "a Reply File has no usable bot token"
        );
        return;
    };
    match client
        .send_media(
            &connection.external_user_id,
            &connection.last_context_token,
            &media,
        )
        .await
    {
        Ok(()) => tracing::debug!(
            target: "neha::channel",
            event = "channel.delivery_sent",
            notice = "file",
            "a Reply File reached the phone"
        ),
        Err(ChannelError::StaleToken) => {
            server
                .channels
                .mark_reauthorization(connection.id, connection.token_generation, "stale token")
                .await;
        }
        Err(_) => tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "file",
            error_kind = "protocol",
            "a Reply File could not be sent"
        ),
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

/// One waiting card before the connection that carries it (and so its short
/// tag) is known.
enum PendingCard {
    Approval {
        approval: Id,
        bot_name: String,
        tool: String,
        summary: String,
        cwd: Option<String>,
        cautions: Vec<Caution>,
        lasting_scope: Option<String>,
    },
    Question {
        text: String,
        options: Vec<String>,
        detail: Option<String>,
    },
    Credential {
        label: String,
        purpose: String,
    },
    Takeover {
        text: String,
    },
}

/// One waiting event's fields, with the card still unaddressed.
struct WaitingPayload {
    run: Id,
    chat: Id,
    bot: Id,
    acting: Id,
    card: PendingCard,
}

/// Delivers one waiting Event to the channel.
///
/// Returns whether the Event passed the channel's own container gate. A Group,
/// Board, or unknown Conversation is refused before any connection is read;
/// the tests ask this entry point instead of repeating its parts.
async fn deliver_waiting(server: &Arc<SpaceServer>, event: &Event) -> bool {
    let Some(payload) = waiting_payload(server, event).await else {
        return false;
    };
    // The channel is one User's private Chat with one Bot. Nothing shared or
    // Board-shaped may leak into it.
    if !channel_container_allowed(server, payload.chat) {
        return false;
    }
    deliver_waiting_card(server, payload).await;
    true
}

async fn deliver_waiting_card(server: &Arc<SpaceServer>, payload: WaitingPayload) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    let WaitingPayload {
        run,
        chat,
        bot,
        acting,
        card,
    } = payload;
    let origin = server.store.channel_run_origin(run).await.ok().flatten();
    let Some(connection_id) = reply_connection_id(
        origin,
        server
            .channels
            .connection_for(acting)
            .map(|connection| (connection.id, connection.target_bot_id)),
        bot,
    ) else {
        tracing::debug!(
            target: "neha::channel",
            event = "channel.delivery_skipped",
            notice = "waiting",
            reason = "target_bot",
            "a waiting card has no channel connection bound to its Bot"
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
    if origin.is_none() && connection.target_bot_id != Some(bot) {
        return;
    }
    let muted = server.state.read().ok().is_some_and(|state| {
        state.notification_muted(acting, NotificationScope::Bot { bot }, Some(bot))
    });
    let suppressed = server
        .presence
        .suppresses(acting, NoticeKind::Waiting, chat);
    let decision = delivery_decision(DeliveryInput {
        origin: origin.is_some(),
        kind: DeliveryKind::Waiting,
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
            notice = "waiting",
            reason = if muted {
                "muted"
            } else if suppressed {
                "presence"
            } else if connection.sync_mode == SyncMode::WechatOnly {
                "wechat_only"
            } else if connection.status != ChannelStatus::Active {
                "inactive"
            } else {
                "window_closed"
            },
            "a waiting card did not reach the phone"
        );
        return;
    }
    if origin.is_some() && connection.last_context_token.trim().is_empty() {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_skipped",
            notice = "waiting",
            reason = "no_context_token",
            "a channel-started waiting card has no context token to answer with"
        );
        return;
    }
    let cross_bot = connection.target_bot_id != Some(bot);
    let single = waiting_total(server, chat) == 1;
    let Some(card) = addressed_card(server, &connection, chat, card, single, cross_bot).await
    else {
        return;
    };
    let mut text = if cross_bot && !matches!(card, WaitingCard::Approval { .. }) {
        // A Question, Credential, or takeover card cannot be answered safely
        // against another Bot's target; send the User to the client instead of
        // inviting a reply the channel would route elsewhere.
        "有一条待处理请求，请在 Neha 客户端查看并回答。".to_owned()
    } else {
        waiting_text(&card)
    };
    // An Approval names its Bot in the title; the other cards do not, so a
    // reply that switched its target Bot still says which Bot is waiting.
    if !matches!(card, WaitingCard::Approval { .. }) && connection.target_bot_id != Some(bot) {
        text = format!(
            "{}{text}",
            cross_bot_prefix(bot_display_name(server, bot).as_deref())
        );
    }
    if let Some(origin) = deep_link_origin(server) {
        text.push('\n');
        text.push_str(&origin);
    }
    match send_text(server, &connection, &text).await {
        Ok(()) => tracing::debug!(
            target: "neha::channel",
            event = "channel.delivery_sent",
            notice = "waiting",
            "a waiting card reached the phone"
        ),
        Err(error) => tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "waiting",
            error = %error,
            "a waiting card could not be sent"
        ),
    }
}

/// Fills in the fields a card needs from the connection and the live state.
async fn addressed_card(
    server: &SpaceServer,
    connection: &ChannelConnection,
    chat: Id,
    card: PendingCard,
    single: bool,
    cross_bot: bool,
) -> Option<WaitingCard> {
    Some(match card {
        PendingCard::Approval {
            approval,
            bot_name,
            tool,
            summary,
            cwd,
            cautions,
            lasting_scope,
        } => WaitingCard::Approval {
            bot_name,
            tag: server
                .channels
                .tag_for_approval(connection.id, approval)
                .await?,
            tool,
            summary: truncate_summary(&summary),
            cwd,
            cautions,
            lasting_scope,
            pending: pending_approvals_in_chat(server, chat),
            single,
            cross_bot,
        },
        PendingCard::Question {
            text,
            options,
            detail,
        } => WaitingCard::Question {
            text,
            options,
            detail,
        },
        PendingCard::Credential { label, purpose } => WaitingCard::Credential { label, purpose },
        PendingCard::Takeover { text } => WaitingCard::Takeover { text },
    })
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
fn waiting_total(server: &SpaceServer, chat: Id) -> usize {
    server.state.read().map_or(0, |state| {
        let approvals = state
            .approvals
            .iter()
            .filter(|view| view.chat == chat && view.decided.is_none() && !view.expired)
            .count();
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
        let vault = state
            .vault_requests
            .values()
            .filter(|view| view.chat == chat && view.pending())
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
fn pending_approvals_in_chat(server: &SpaceServer, chat: Id) -> usize {
    server.state.read().map_or(0, |state| {
        state
            .approvals
            .iter()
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
            if !approval_pending(server, data.approval) {
                return None;
            }
            let lasting_scope = lasting_scope_text(&data);
            Some(WaitingPayload {
                run: data.run,
                chat: data.chat,
                bot: data.bot,
                acting: data.acting,
                card: PendingCard::Approval {
                    approval: data.approval,
                    bot_name: bot_display_name(server, data.bot)
                        .unwrap_or_else(|| "Bot".to_owned()),
                    tool: data.tool,
                    summary: data.summary,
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
                card: PendingCard::Question {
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
            if !vault_request_pending(server, data.request) {
                return None;
            }
            Some(WaitingPayload {
                run: data.run,
                chat: data.chat,
                bot: data.bot,
                acting: data.acting,
                card: PendingCard::Credential {
                    label: data.label,
                    purpose: data.purpose,
                },
            })
        }
        EventKind::RunWaiting => {
            let data = serde_json::from_value::<RunWaiting>(event.data.clone()).ok()?;
            // Only a pending takeover request with a request id asks the User
            // for an answer; a control wait says the User already holds the screen.
            if data.reason != RunWaitReason::Takeover
                || data.answer.is_some()
                || data.request.is_none()
            {
                return None;
            }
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
                card: PendingCard::Takeover {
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
    finished_run(server, data)
        .await
        .map(|run| (run.chat, run.bot))
}

/// Drives the real waiting delivery entry point for the channel's tests.
///
/// A false answer is the container gate's refusal: no connection, card,
/// approval tag, or external send is reached for that Event.
#[cfg(feature = "test-support")]
pub async fn deliver_waiting_for_test(server: &Arc<SpaceServer>, event: &Event) -> bool {
    deliver_waiting(server, event).await
}

/// Returns whether the Approval the event named still waits for an answer.
fn approval_pending(server: &SpaceServer, approval: Id) -> bool {
    server.state.read().is_ok_and(|state| {
        state
            .approvals
            .iter()
            .find(|view| view.approval == approval)
            .is_some_and(|view| view.decided.is_none() && !view.expired)
    })
}

/// Returns whether the Question the event named still waits for an answer.
fn question_pending(server: &SpaceServer, question: Id) -> bool {
    server.state.read().is_ok_and(|state| {
        state
            .questions
            .get(&question)
            .is_some_and(|view| view.pending())
    })
}

/// Returns whether the Credential request the event named still waits.
fn vault_request_pending(server: &SpaceServer, request: Id) -> bool {
    server.state.read().is_ok_and(|state| {
        state
            .vault_requests
            .get(&request)
            .is_some_and(|view| view.pending())
    })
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
    use crate::state::{BoardView, ChatView, GroupView, State};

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
            bot_name: "Ada".to_owned(),
            tag: "#A2".to_owned(),
            tool: "shell".to_owned(),
            summary: "run git status".to_owned(),
            cwd: Some("/work/neha".to_owned()),
            cautions: vec![Caution::NotUndoable],
            lasting_scope: lasting_scope.map(str::to_owned),
            pending,
            single: pending == 1,
            cross_bot: false,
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
}
