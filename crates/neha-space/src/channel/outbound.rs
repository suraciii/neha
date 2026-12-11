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
    ApprovalRequested, Event, EventKind, NotificationScope, QuestionRequested, RunFinished,
    RunStatus, RunWaitReason, RunWaiting, VaultRequested,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_channel::{ChannelError, MediaKind, OutboundMedia};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::task::JoinHandle;

use super::service::{ChannelConnection, ChannelStatus, SyncMode};
use super::{LONG_RUN_US, TYPING_INTERVAL, now_micros};
use crate::blobs::BlobStream;
use crate::error::ApiError;
use crate::presence::NoticeKind;
use crate::server::SpaceServer;
use crate::state::FileView;

/// The largest File body one channel message carries.
const MAX_MEDIA_BYTES: u64 = 32 * 1024 * 1024;
/// The longest failure excerpt a channel message carries.
const ERROR_TEXT_LIMIT: usize = 500;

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
    if !super::enabled_from_env() {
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
        let Ok(page) = reader.events_from(before, 256).await else {
            return;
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
        | EventKind::RunWaiting => deliver_waiting(server, event).await,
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
                let until = super::now_micros().saturating_add(super::RATE_LIMIT_PAUSE_US);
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
    /// A finished Run's result; only a long one reaches the phone.
    Result { long_run: bool },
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
/// no mute, and — for a result — a Run longer than two minutes. A waiting card
/// needs no duration: the User must answer it.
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
        DeliveryKind::Result { long_run: true } => Delivery::Proactive,
        DeliveryKind::Result { long_run: false } => Delivery::Skip,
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
    Approval { tool: String, tag: String },
    /// A Question with its optional numbered choices.
    Question { text: String, options: Vec<String> },
    /// A credential request; the User answers in the Neha client.
    Credential,
    /// The Bot asks the User to take the screen.
    Takeover { text: String },
}

/// Renders one waiting card as the plain text WeChat shows.
pub(crate) fn waiting_text(card: &WaitingCard) -> String {
    match card {
        WaitingCard::Approval { tool, tag } => format!(
            "审批请求 {tag}：{tool}\n回复 1 {tag} 允许一次、2 {tag} 总是允许、0 {tag} 拒绝。"
        ),
        WaitingCard::Question { text, options } => {
            let mut out = String::new();
            if options.is_empty() {
                out.push_str("提问\n");
                out.push_str(text.trim());
                out.push_str("\n回复文字；/skip 跳过。");
            } else {
                out.push_str(&format!("提问（{} 个选项）\n", options.len()));
                out.push_str(text.trim());
                out.push('\n');
                for (index, option) in options.iter().enumerate() {
                    out.push_str(&format!("{}. {option}\n", index + 1));
                }
                out.push_str("回复编号或文字；/skip 跳过。");
            }
            out
        }
        WaitingCard::Credential => "凭据请求：请打开 Neha 客户端输入；回复 0 拒绝。".to_owned(),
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
    reply_text: Option<String>,
    reply_file: Option<FileView>,
}

async fn deliver_run_finished(server: &Arc<SpaceServer>, event: &Event) {
    let Ok(data) = serde_json::from_value::<RunFinished>(event.data.clone()) else {
        return;
    };
    if !matches!(data.status, RunStatus::Succeeded | RunStatus::Failed) {
        return;
    }
    let Some(run) = finished_run(server, &data).await else {
        return;
    };
    let Some(connection) = server.channels.connection_for(run.acting) else {
        return;
    };
    let origin = server
        .store
        .channel_run_origin(data.run)
        .await
        .ok()
        .flatten();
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
    // A User's Run and an Automation Run follow the same long-run rule; only a
    // Run this channel started skips it.
    let long_run = run.started_at.is_some_and(|started| {
        event
            .at
            .as_microseconds()
            .saturating_sub(started.as_microseconds())
            > LONG_RUN_US
    });
    let decision = delivery_decision(DeliveryInput {
        origin: origin.is_some(),
        kind: DeliveryKind::Result { long_run },
        suppressed,
        muted,
        mode: connection.sync_mode,
        window_open: proactive_window_open(&connection),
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
    // A Group is never pushed to a 1:1 channel.
    if server
        .state
        .read()
        .is_ok_and(|state| state.groups.contains_key(&run.chat))
    {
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
        reply_text: message.map(|message| message.text),
        reply_file,
    })
}

/// Sends one Reply File after its text, if the channel can carry it.
///
/// A File larger than the channel's limit leaves the text in place and sends a
/// short hint instead. A media failure never rolls the text back.
async fn deliver_file(server: &Arc<SpaceServer>, connection: &ChannelConnection, file: &FileView) {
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

/// Returns whether a proactive message may use this connection now.
fn proactive_window_open(connection: &ChannelConnection) -> bool {
    connection.status == ChannelStatus::Active
        && !connection.last_context_token.trim().is_empty()
        && connection.proactive_window_open(now_micros())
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
    } else if !proactive_window_open(connection) {
        "window_closed"
    } else {
        "short_run"
    }
}

async fn deliver_waiting(server: &Arc<SpaceServer>, event: &Event) {
    let Some((run, chat, bot, acting, card)) = waiting_payload(server, event).await else {
        return;
    };
    // A Group is never pushed to a 1:1 channel.
    {
        let Ok(state) = server.state.read() else {
            return;
        };
        if state.groups.contains_key(&chat) {
            return;
        }
    }
    let Some(connection) = server.channels.connection_for(acting) else {
        return;
    };
    let muted = server.state.read().ok().is_some_and(|state| {
        state.notification_muted(acting, NotificationScope::Bot { bot }, Some(bot))
    });
    let origin = server.store.channel_run_origin(run).await.ok().flatten();
    let suppressed = server
        .presence
        .suppresses(acting, NoticeKind::Waiting, chat);
    let decision = delivery_decision(DeliveryInput {
        origin: origin.is_some(),
        kind: DeliveryKind::Waiting,
        suppressed,
        muted,
        mode: connection.sync_mode,
        window_open: proactive_window_open(&connection),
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
    let mut text = waiting_text(&card);
    let origin = server.browser_origin();
    if origin.starts_with("https://") {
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

/// Parses one waiting event into the fields every card needs.
///
/// A waiting card reads Hot state, where a pending Approval, Question, or
/// Credential request still lives. The id the event names must still be
/// pending, or an answer recorded before delivery makes the card stale.
async fn waiting_payload(
    server: &SpaceServer,
    event: &Event,
) -> Option<(Id, Id, Id, Id, WaitingCard)> {
    match event.kind {
        EventKind::ApprovalRequested => {
            let data = serde_json::from_value::<ApprovalRequested>(event.data.clone()).ok()?;
            if event.acting != Some(data.acting) {
                return None;
            }
            if !approval_pending(server, data.approval) {
                return None;
            }
            let connection = server.channels.connection_for(data.acting)?;
            let tag = server
                .channels
                .tag_for_approval(connection.id, data.approval)
                .await?;
            Some((
                data.run,
                data.chat,
                data.bot,
                data.acting,
                WaitingCard::Approval {
                    tool: data.tool,
                    tag,
                },
            ))
        }
        EventKind::QuestionRequested => {
            let data = serde_json::from_value::<QuestionRequested>(event.data.clone()).ok()?;
            if event.acting != Some(data.acting) {
                return None;
            }
            if !question_pending(server, data.question) {
                return None;
            }
            Some((
                data.run,
                data.chat,
                data.bot,
                data.acting,
                WaitingCard::Question {
                    text: data.input.text,
                    options: data.input.options.unwrap_or_default(),
                },
            ))
        }
        EventKind::VaultRequested => {
            let data = serde_json::from_value::<VaultRequested>(event.data.clone()).ok()?;
            if event.acting != Some(data.acting) {
                return None;
            }
            if !vault_request_pending(server, data.request) {
                return None;
            }
            Some((
                data.run,
                data.chat,
                data.bot,
                data.acting,
                WaitingCard::Credential,
            ))
        }
        EventKind::RunWaiting => {
            let data = serde_json::from_value::<RunWaiting>(event.data.clone()).ok()?;
            // Only a pending takeover request asks the User for an answer; a
            // control wait says the User already holds the screen.
            if data.reason != RunWaitReason::Takeover || data.answer.is_some() {
                return None;
            }
            let state = server.state.read().ok()?;
            let run = state.runs.get(&data.run)?;
            if run.quiet || run.subagent.is_some() {
                return None;
            }
            // The User answered or the Run resumed before delivery: the
            // request is no longer pending.
            let pending = run.waiting.as_ref().is_some_and(|wait| {
                wait.reason == RunWaitReason::Takeover
                    && wait.answer.is_none()
                    && (data.request.is_none() || wait.request == data.request)
            });
            if !pending {
                return None;
            }
            Some((
                data.run,
                run.chat,
                run.bot,
                run.acting,
                WaitingCard::Takeover {
                    text: data.text.unwrap_or_default(),
                },
            ))
        }
        _ => None,
    }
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
    /// The typing ticket of each connection, fetched once and reused.
    tickets: HashMap<Id, String>,
    /// Each Run's channel origin, cached for as long as the Run appears in the
    /// live state. `None` says the Run was not started by a channel.
    origins: HashMap<Id, Option<Id>>,
    /// The connections whose indicator is currently on.
    typed: HashSet<Id>,
}

/// Reports the typing indicator for the active Runs this channel started.
///
/// Every failure is silent: a typing indicator is cosmetic and must never
/// disturb delivery. Tickets stay in memory for as long as their connection.
async fn typing_tick(server: &Arc<SpaceServer>, state: &mut TypingState) {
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
        stop_typing(server, state, connection).await;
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
        if connection.status != ChannelStatus::Active
            || connection.last_context_token.trim().is_empty()
            || connection
                .token
                .as_deref()
                .is_none_or(|token| token.is_empty())
        {
            continue;
        }
        let Some(ticket) = connection_ticket(server, state, &connection).await else {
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

/// Fetches one connection's typing ticket, reusing the in-memory copy.
async fn connection_ticket(
    server: &Arc<SpaceServer>,
    state: &mut TypingState,
    connection: &ChannelConnection,
) -> Option<String> {
    if let Some(ticket) = state.tickets.get(&connection.id) {
        return Some(ticket.clone());
    }
    let client = server.channels.client(connection).ok()?;
    let ticket = client
        .typing_ticket(
            &connection.external_user_id,
            Some(connection.last_context_token.as_str()),
        )
        .await
        .ok()?;
    state.tickets.insert(connection.id, ticket.clone());
    Some(ticket)
}

/// Best-effort cancels the indicator of one connection whose Runs ended.
async fn stop_typing(server: &Arc<SpaceServer>, state: &mut TypingState, connection: Id) {
    let Some(connection) = server.channels.connection(connection) else {
        return;
    };
    if connection.last_context_token.trim().is_empty()
        || connection
            .token
            .as_deref()
            .is_none_or(|token| token.is_empty())
    {
        return;
    }
    let Some(ticket) = connection_ticket(server, state, &connection).await else {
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

    fn smart() -> DeliveryInput {
        DeliveryInput {
            origin: false,
            kind: DeliveryKind::Result { long_run: true },
            suppressed: false,
            muted: false,
            mode: SyncMode::Smart,
            window_open: true,
            active: true,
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
        assert_eq!(
            delivery_decision(DeliveryInput {
                kind: DeliveryKind::Result { long_run: false },
                ..smart()
            }),
            Delivery::Skip
        );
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

    #[test]
    fn waiting_cards_name_the_tag_and_number_every_option() {
        let approval = waiting_text(&WaitingCard::Approval {
            tool: "shell".to_owned(),
            tag: "#A2".to_owned(),
        });
        assert!(approval.contains("审批请求 #A2：shell"));
        assert!(approval.contains("回复 1 #A2 允许一次"));
        assert!(approval.contains("2 #A2 总是允许"));
        assert!(approval.contains("0 #A2 拒绝"));

        let question = waiting_text(&WaitingCard::Question {
            text: "Which one?".to_owned(),
            options: vec!["First".to_owned(), "Second".to_owned()],
        });
        assert!(question.contains("提问（2 个选项）"));
        assert!(question.contains("Which one?"));
        assert!(question.contains("1. First"));
        assert!(question.contains("2. Second"));
        assert!(question.contains("回复编号或文字；/skip 跳过。"));

        let open = waiting_text(&WaitingCard::Question {
            text: "Say something".to_owned(),
            options: Vec::new(),
        });
        assert!(open.contains("提问\nSay something"));
        assert!(open.contains("回复文字；/skip 跳过。"));

        assert_eq!(
            waiting_text(&WaitingCard::Credential),
            "凭据请求：请打开 Neha 客户端输入；回复 0 拒绝。"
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
}
