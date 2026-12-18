//! The inbound half of a chat channel: one delivered message, one Command.
//!
//! A poller hands the Space what the external account received. The Space
//! checks that the connection is still live and that the sender is the bound
//! account, records the reply context, and turns the text into at most one
//! Command: a control command, an answer to a waiting Approval, Question,
//! takeover, or credential request, or a normal Message with its Files.
//!
//! Every Command id is derived from the protocol's message id and the action,
//! so a redelivered message never records a second Command.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, QuestionDecision, RunStatus};
use neha::surface::{CommandCall, FileSummary, MessageSend, MessageSendResult};
use neha_channel::{InboundMedia, MediaKind};

use super::channel_outbound as outbound;
use crate::channel::{ChannelConnection, ChannelInbound, ChannelStatus};
use crate::commands::{FileUpload, Outcome};
use crate::error::ApiError;
use crate::identity::{Account, Session};
use crate::server::SpaceServer;
use crate::state::waits::{ActiveWait, WaitSlots};
use crate::state::{ChatStatus, ContainerKind, State, StateAccess};

/// The most Files one inbound message may hand to the Space.
const MAX_FILES: usize = 4;

/// The guidance when the bound account has no target Bot.
const NO_TARGET_BOT: &str = "还没有可用的 Bot。创建或启用 Bot 后，这里会自动跟随你的主助手。";
/// The guidance when the chosen Bot can no longer be used by this User.
const TARGET_BOT_UNAVAILABLE: &str = "当前目标 Bot 暂时不可用，请确认 Bot 已创建并启用。";

/// The short help a User reads when they send `/help`.
const HELP: &str = "你可以这样回复：
1 #A<n>：允许该操作（同意 / 可以 / 好 也可以）
2 #A<n>：总是允许该操作
0 #A<n>：拒绝该操作（不用 / 取消 也可以）
<回答> #Q<编号>：回答指定提问；/skip #Q<编号> 跳过
全部允许：允许当前对话中所有待批操作
直接回复编号或文字：回答提问
/skip：跳过当前提问
/stop：停止正在运行的任务
/status：查看 Bot、Chat 与待处理事项
发送图片、文件或语音：保存到 Chat
任务完成后 24 小时内，我会把结果推送到这里。";

/// The kind of answer a tagged control text carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TagKind {
    /// Allow this one action.
    Allow,
    /// Allow this action and everything its lasting scope covers.
    Always,
    /// Deny this action.
    Deny,
}

/// What one inbound text means to the Space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ControlText {
    /// `/stop`
    Stop,
    /// `/status`
    Status,
    /// `/help`
    Help,
    /// An answer to one tagged Approval.
    Tagged {
        /// The answer.
        kind: TagKind,
        /// The numeric tag, without the `#A` prefix.
        tag: u64,
    },
    /// An answer addressed to one Question by its deterministic `#Q<8hex>`
    /// tag.
    TaggedQuestion {
        /// The lowercase hex tag without the `#Q` prefix.
        tag: String,
        /// The option number, `/skip`/`跳过`, or answer text before the tag.
        answer: String,
    },
    /// `全部允许` / `allow all`
    AllowAll,
    /// `/skip` / `跳过`
    Skip,
    /// A bare number, such as a Question option.
    Number(u32),
    /// Anything else: a Question answer or a normal Message.
    Text,
}

/// The one waiting request a bare word may answer.
enum Pending {
    /// An Approval that waits.
    Approval { approval: Id },
    /// A pending Question, which any text answers.
    Question {
        question: Id,
        options: Option<Vec<String>>,
    },
    /// A takeover request.
    Takeover { run: Id, request: Id },
    /// A credential request.
    Vault { request: Id },
}

/// How one inbound message's text may be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reading {
    /// The message carries Files, so its text is a caption for them.
    Caption,
    /// The text stands alone and may be a command or an answer.
    Text(ControlText),
}

/// What one Chat's live state offers the `/status` answer.
struct ChatAttention {
    bot_name: String,
    chat_status: ChatStatus,
    approvals: Vec<(Id, String)>,
    questions: Vec<(Id, String)>,
    takeovers: Vec<(Id, Option<String>)>,
    vaults: Vec<String>,
    other_approvals: Vec<(Id, Id, Id, Id, String)>,
    other_questions: Vec<(Id, Id, Id, Id, String)>,
}

/// Handles one inbound channel message.
pub async fn handle(server: &Arc<SpaceServer>, inbound: ChannelInbound) -> Result<(), ApiError> {
    server.channels.ensure_loaded().await?;
    let Some(mut connection) = server.channels.connection(inbound.connection) else {
        return Ok(());
    };
    if connection.status != ChannelStatus::Active {
        if connection.status == ChannelStatus::Paused {
            // A user message resumes a rate-limit pause; answering keeps the
            // poller from recording the message as handled and advancing.
            if !server
                .channels
                .resume_for_inbound(connection.id, connection.token_generation)
                .await
            {
                return Err(ApiError::unavailable(
                    "the channel connection could not be resumed",
                ));
            }
            connection.status = ChannelStatus::Active;
        } else {
            // Never report success without delivering: the poller would mark
            // the message handled and skip it forever.
            return Err(ApiError::unavailable(
                "the channel connection is not active",
            ));
        }
    }
    if inbound.sender_id != connection.external_user_id {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.sender_mismatch",
            connection = %connection.id,
            "an inbound channel message named a sender that is not the bound account"
        );
        return Ok(());
    }
    server
        .channels
        .record_inbound(
            connection.id,
            &inbound.context_token,
            crate::channel::now_micros(),
        )
        .await?;
    // The reply needs the context this message just recorded, so read the
    // connection state back after the write instead of answering with the
    // pre-message snapshot.
    if let Some(updated) = server.channels.connection(connection.id) {
        connection = updated;
    }
    let account = server.plane.acting_account(connection.user_id)?;
    let now = crate::channel::now_micros();
    let session = Session {
        id: Id::new(),
        kind: "channel".to_owned(),
        name: "WeChat".to_owned(),
        created_at: now,
        last_seen: now,
        credential_source: None,
    };
    tracing::debug!(
        target: "neha::channel",
        event = "channel.inbound.received",
        connection = %connection.id,
        message = %inbound.message_id,
        files = inbound.files.len(),
        "a channel message entered the Space"
    );
    let target_bot = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        connection.target_bot(&state)
    };
    let Some(bot) = target_bot else {
        reply(server, &connection, NO_TARGET_BOT).await;
        return Ok(());
    };
    let Some(chat) = (match chat_for(server, bot, account.id) {
        Some(chat) => Some(chat),
        None => open_chat(server, &connection, &account, &session, &inbound, bot).await,
    }) else {
        reply(server, &connection, TARGET_BOT_UNAVAILABLE).await;
        return Ok(());
    };
    dispatch(server, &connection, &account, &session, &inbound, bot, chat).await
}

/// Parses one inbound text into the action a User asked for.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn classify_text(text: &str) -> ControlText {
    let text = text.trim();
    if text.is_empty() {
        return ControlText::Text;
    }
    let lower = text.to_ascii_lowercase();
    match lower.as_str() {
        "/stop" => return ControlText::Stop,
        "/status" => return ControlText::Status,
        "/help" => return ControlText::Help,
        "/skip" | "跳过" => return ControlText::Skip,
        "全部允许" | "allow all" => return ControlText::AllowAll,
        _ => {}
    }
    if let Some((kind, tag)) = parse_tagged(text) {
        return ControlText::Tagged { kind, tag };
    }
    if let Some((tag, answer)) = parse_tagged_question(text) {
        return ControlText::TaggedQuestion { tag, answer };
    }
    if text.chars().all(|character| character.is_ascii_digit())
        && let Ok(number) = text.parse::<u32>()
    {
        return ControlText::Number(number);
    }
    ControlText::Text
}

/// Reads one inbound message's text.
///
/// A message that carries Files is a caption for them: reading its text as a
/// `/command`, a `#A<n>` tag, or an answer would both misread the User and
/// drop the attachment, so it always routes as a normal Message.
pub(crate) fn read_inbound(inbound: &ChannelInbound) -> Reading {
    if inbound.files.is_empty() {
        Reading::Text(classify_text(inbound.text.as_deref().unwrap_or_default()))
    } else {
        Reading::Caption
    }
}

/// Parses `1 #A3`, `允许 #A3`, or `always #A3` into an answer and its tag.
fn parse_tagged(text: &str) -> Option<(TagKind, u64)> {
    let mut tokens = text.split_whitespace().collect::<Vec<_>>();
    let tag_token = tokens.pop()?;
    if tokens.is_empty() {
        return None;
    }
    let keyword = tokens.join(" ").to_ascii_lowercase();
    let kind = match keyword.as_str() {
        "1" | "允许" | "同意" | "可以" | "好" | "allow" => TagKind::Allow,
        "2" | "总是允许" | "always" => TagKind::Always,
        "0" | "拒绝" | "不用" | "取消" | "deny" => TagKind::Deny,
        _ => return None,
    };
    let digits = tag_token
        .strip_prefix("#A")
        .or_else(|| tag_token.strip_prefix("#a"))?;
    if digits.is_empty() || !digits.chars().all(|character| character.is_ascii_digit()) {
        return None;
    }
    let tag = digits.parse::<u64>().ok()?;
    (tag > 0).then_some((kind, tag))
}

/// Parses `<answer> #Q<8hex>` into its lowercase tag and answer text.
///
/// The tag must be the last whitespace-separated token and the answer must be
/// non-empty; `#Q` is accepted in any case.
fn parse_tagged_question(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim();
    let mut tokens = trimmed.rsplitn(2, char::is_whitespace);
    let tag_token = tokens.next()?;
    let tag = crate::channel::batch::parse_question_tag_token(tag_token)?;
    let answer = tokens.next()?.trim();
    (!answer.is_empty()).then(|| (tag, answer.to_owned()))
}

/// Derives the deterministic id of one action on one inbound message.
fn command_id(inbound: &ChannelInbound, action: &[u8]) -> Id {
    let connection = inbound.connection.to_string();
    Id::from_deterministic(
        inbound.received_at_ms.max(1) as u64,
        &[
            b"channel-inbound",
            connection.as_bytes(),
            inbound.message_id.as_bytes(),
            action,
        ],
    )
}

/// Runs one command idempotently for the channel's own Session.
async fn execute(
    server: &Arc<SpaceServer>,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    action: &[u8],
    call: CommandCall,
) -> Result<Outcome, ApiError> {
    let context = server.command_context();
    let outcome = crate::commands::execute(
        &context,
        account,
        session,
        command_id(inbound, action),
        call,
    )
    .await?;
    // Persist the Run origins before waking a Bot: a failed write must make
    // the poller retry, and the replay finds the command already recorded.
    record_origins(server, inbound.connection, &outcome)
        .await
        .map_err(|error| {
            ApiError::internal(format!(
                "the channel Run origin could not be recorded: {error}"
            ))
        })?;
    // The command only queued work for the Bots: their pump starts the Run.
    // The socket and Bot HTTP paths wake it the same way, so dropping `queued`
    // here would leave a WeChat message's Run waiting for unrelated work.
    for bot in &outcome.queued {
        server.runs.enqueue_deps(&server.run_deps(), *bot);
    }
    Ok(outcome)
}

/// Delivers one reply, logging a delivery failure instead of failing the input.
async fn reply(server: &Arc<SpaceServer>, connection: &ChannelConnection, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    if let Err(error) = outbound::send_text(server, connection, text).await {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.reply_failed",
            connection = %connection.id,
            error = %error,
            "a channel reply could not be delivered"
        );
    }
}

/// Returns the Chat this User holds with the Bot, when both are usable.
fn chat_for(server: &SpaceServer, bot: Id, user: Id) -> Option<Id> {
    let state = server.state.read().ok()?;
    state.can_use_bot(bot, user)?;
    state.chat_with(bot, user).map(|chat| chat.id)
}

/// Opens a shared Bot's first chat for this User, then returns it.
///
/// A Bot shared by a teammate has no Member chat until the first message, so
/// the channel opens it with the same `ChatOpen` a client sends instead of
/// reporting the Bot unavailable.
async fn open_chat(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    bot: Id,
) -> Option<Id> {
    let can_use = server
        .state
        .read()
        .ok()
        .is_some_and(|state| state.can_use_bot(bot, account.id).is_some());
    if !can_use {
        return None;
    }
    let call = CommandCall::ChatOpen { bot };
    if let Err(error) = execute(server, account, session, inbound, b"chat-open", call).await {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.chat_open_failed",
            connection = %connection.id,
            error = %error,
            "a shared Bot's chat could not be opened"
        );
        return None;
    }
    chat_for(server, bot, account.id)
}

/// Routes one inbound message that passed the connection checks.
async fn dispatch(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    bot: Id,
    chat: Id,
) -> Result<(), ApiError> {
    let text = inbound.text.as_deref().unwrap_or_default().trim();
    let control = match read_inbound(inbound) {
        Reading::Caption => {
            // A caption never answers anything: matching its text would both
            // misread the User and drop the Files it belongs to.
            return send_message(server, connection, account, session, inbound, chat, text).await;
        }
        Reading::Text(control) => control,
    };
    match &control {
        ControlText::Stop => {
            return stop_run(server, connection, account, session, inbound, chat).await;
        }
        ControlText::Status => {
            match status_summary(server, connection, account.id, chat, bot).await {
                Ok(summary) => reply(server, connection, &summary).await,
                Err(error) => reply(server, connection, &format!("状态读取失败：{error}")).await,
            }
            return Ok(());
        }
        ControlText::Help => {
            reply(server, connection, HELP).await;
            return Ok(());
        }
        ControlText::Tagged { kind, tag } => {
            return decide_tagged(server, connection, account, session, inbound, *kind, *tag).await;
        }
        ControlText::TaggedQuestion { tag, answer } => {
            return answer_tagged_question(
                server, connection, account, session, inbound, tag, answer,
            )
            .await;
        }
        ControlText::AllowAll => {
            return allow_all(server, connection, account, session, inbound, chat).await;
        }
        ControlText::Skip | ControlText::Number(_) | ControlText::Text => {}
    }
    if !text.is_empty()
        && let Some(pending) = only_pending(server, chat).await
        && settle_pending(
            server, connection, account, session, inbound, pending, text, &control,
        )
        .await?
    {
        return Ok(());
    }
    if !text.is_empty()
        && !chat_waiting_exists(server, chat).await
        && let Some(pending) = unique_answerable_pending(server, account.id, chat).await
        && settle_pending(
            server, connection, account, session, inbound, pending, text, &control,
        )
        .await?
    {
        return Ok(());
    }
    send_message(server, connection, account, session, inbound, chat, text).await
}

/// Answers one `#Q<8hex>` tagged reply.
///
/// The scan covers every container the account may answer in. No match, a
/// handled/expired Question, or an ambiguous tag answers with a short notice
/// and never becomes an ordinary Message.
#[allow(clippy::too_many_arguments)]
async fn answer_tagged_question(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    tag: &str,
    answer: &str,
) -> Result<(), ApiError> {
    let tag_text = format!("#Q{tag}");
    let found = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        tagged_question_match(&state, account.id, tag)
    };
    let (question, options) = match found {
        TaggedQuestionMatch::Found { question, options } => (question, options),
        TaggedQuestionMatch::Handled => {
            reply(
                server,
                connection,
                &format!("{tag_text} 对应的提问已处理或已失效。"),
            )
            .await;
            return Ok(());
        }
        TaggedQuestionMatch::Missing => {
            reply(
                server,
                connection,
                &format!("没有找到 {tag_text} 对应的待回答提问。"),
            )
            .await;
            return Ok(());
        }
        TaggedQuestionMatch::Conflict => {
            reply(
                server,
                connection,
                &format!("没有找到 {tag_text} 对应的唯一待回答提问。"),
            )
            .await;
            return Ok(());
        }
    };
    let answer = answer.trim();
    let lower = answer.to_ascii_lowercase();
    let reply_control = if lower == "/skip" || answer == "跳过" {
        ControlText::Skip
    } else if answer.chars().all(|character| character.is_ascii_digit())
        && let Ok(number) = answer.parse::<u32>()
        && number >= 1
        && options
            .as_ref()
            .is_some_and(|options| (number as usize) <= options.len())
    {
        ControlText::Number(number)
    } else {
        ControlText::Text
    };
    answer_question(
        server,
        connection,
        account,
        session,
        inbound,
        question,
        options.as_deref(),
        answer,
        &reply_control,
    )
    .await
}

/// The result of matching one deterministic `#Q` tag against current state.
enum TaggedQuestionMatch {
    Found {
        question: Id,
        options: Option<Vec<String>>,
    },
    Handled,
    Missing,
    Conflict,
}

/// Matches one lowercase 8-hex tag against the Questions this account may
/// answer in any container.
fn tagged_question_match(state: &State, account: Id, tag: &str) -> TaggedQuestionMatch {
    let mut found = Vec::new();
    let mut known = false;
    for question in state.questions.values() {
        if crate::channel::batch::question_tag_hex(question.question) != tag {
            continue;
        }
        known = true;
        if !question.pending() {
            continue;
        }
        let Some(run) = state.runs.get(&question.run) else {
            continue;
        };
        if run.status != RunStatus::Waiting || run.question != Some(question.question) {
            continue;
        }
        if state.question_refusal(question, account).is_some() {
            continue;
        }
        found.push((question.question, question.input.options.clone()));
    }
    match found.len() {
        0 if known => TaggedQuestionMatch::Handled,
        0 => TaggedQuestionMatch::Missing,
        1 => {
            let (question, options) = found.pop().expect("one match");
            TaggedQuestionMatch::Found { question, options }
        }
        _ => TaggedQuestionMatch::Conflict,
    }
}

/// Settles the one pending item a bare reply addresses, when it matches.
#[allow(clippy::too_many_arguments)]
async fn settle_pending(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    pending: Pending,
    text: &str,
    control: &ControlText,
) -> Result<bool, ApiError> {
    match pending {
        Pending::Approval { approval } => {
            let Some(kind) = exact_approval_word(text) else {
                return Ok(false);
            };
            decide_approval(
                server, connection, account, session, inbound, approval, kind,
            )
            .await?;
            Ok(true)
        }
        Pending::Question { question, options } => {
            answer_question(
                server,
                connection,
                account,
                session,
                inbound,
                question,
                options.as_deref(),
                text,
                control,
            )
            .await?;
            Ok(true)
        }
        Pending::Takeover { run, request } => {
            if !declines_takeover(text) {
                return Ok(false);
            }
            let call = CommandCall::TakeoverDecide {
                run,
                request,
                take_control: false,
            };
            finish(
                server,
                connection,
                account,
                session,
                inbound,
                b"takeover-decline",
                call,
                "已回复不需要你接管屏幕，任务会继续。",
            )
            .await?;
            Ok(true)
        }
        Pending::Vault { request } => {
            if !declines_vault(text) {
                return Ok(false);
            }
            let call = CommandCall::VaultDecline { request };
            finish(
                server,
                connection,
                account,
                session,
                inbound,
                b"vault-decline",
                call,
                "已拒绝该凭据请求。",
            )
            .await?;
            Ok(true)
        }
    }
}

/// Stops the Chat's active Run, when it has one.
async fn stop_run(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    chat: Id,
) -> Result<(), ApiError> {
    let Some(run) = active_run(server, chat) else {
        reply(server, connection, "当前没有运行中的任务。").await;
        return Ok(());
    };
    finish(
        server,
        connection,
        account,
        session,
        inbound,
        b"run-stop",
        CommandCall::RunStop { run },
        "已停止正在运行的任务。",
    )
    .await
}

/// Runs one command and replies with its confirmation or a short reason.
#[allow(clippy::too_many_arguments)]
async fn finish(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    action: &[u8],
    call: CommandCall,
    confirmation: &str,
) -> Result<(), ApiError> {
    match execute(server, account, session, inbound, action, call).await {
        Ok(_) => reply(server, connection, confirmation).await,
        Err(error) => {
            reply(server, connection, &format!("操作未完成：{error}")).await;
        }
    }
    Ok(())
}

/// Answers a tagged Approval, showing its tag when it is gone.
#[allow(clippy::too_many_arguments)]
async fn decide_tagged(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    kind: TagKind,
    tag: u64,
) -> Result<(), ApiError> {
    let tag_text = format!("#A{tag}");
    let Some(approval) = server
        .channels
        .approval_for_tag(connection.id, &tag_text)
        .await
    else {
        reply(
            server,
            connection,
            &format!("没有找到 {tag_text} 对应的待批操作。"),
        )
        .await;
        return Ok(());
    };
    if !approval_pending(server, approval).await {
        reply(
            server,
            connection,
            &format!("{tag_text} 对应的操作已处理或已失效。"),
        )
        .await;
        return Ok(());
    }
    decide_approval(
        server, connection, account, session, inbound, approval, kind,
    )
    .await
}

/// Returns whether the Approval still waits in this Chat.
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

/// Returns whether the Approval still waits for an answer in any container.
#[cfg(test)]
fn approval_waiting(state: &State, approval: Id) -> bool {
    state
        .approvals
        .iter()
        .any(|view| view.approval == approval && view.decided.is_none() && !view.expired)
}

/// Returns whether an Approval supports a lasting answer.
async fn approval_supports_lasting(server: &SpaceServer, approval: Id) -> bool {
    server
        .store
        .reader()
        .approval_by_id(approval)
        .await
        .ok()
        .flatten()
        .is_some_and(|view| view.lasting_scope.is_some())
}

/// Answers one Approval.
async fn decide_approval(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    approval: Id,
    kind: TagKind,
) -> Result<(), ApiError> {
    let (allow, lasting, action, confirmation): (bool, bool, &[u8], &str) = match kind {
        TagKind::Allow => (true, false, b"approval-allow", "已允许该操作。"),
        TagKind::Always => (true, true, b"approval-allow-lasting", "已总是允许该操作。"),
        TagKind::Deny => (false, false, b"approval-deny", "已拒绝该操作。"),
    };
    if lasting && !approval_supports_lasting(server, approval).await {
        reply(
            server,
            connection,
            "当前操作不支持「总是允许」，请回复 1 允许或 0 拒绝。",
        )
        .await;
        return Ok(());
    }
    let call = CommandCall::ApprovalDecide {
        approval,
        allow,
        lasting,
    };
    finish(
        server,
        connection,
        account,
        session,
        inbound,
        action,
        call,
        confirmation,
    )
    .await
}

/// Returns the one Approval in this Chat, when exactly one waits.
async fn only_pending(server: &SpaceServer, chat: Id) -> Option<Pending> {
    let approvals = server
        .store
        .reader()
        .pending_approvals(Some(chat), false)
        .await
        .ok()?;
    let vault_requests = server
        .store
        .reader()
        .pending_vault_requests(None, Some(chat), false)
        .await
        .ok()?;
    let state = server.state.read().ok()?;
    let mut pending = Vec::new();
    for view in &approvals {
        if view.chat == chat && view.decided.is_none() && !view.expired {
            pending.push(Pending::Approval {
                approval: view.approval,
            });
        }
    }
    for view in state.questions.values() {
        if view.chat == chat && view.pending() {
            pending.push(Pending::Question {
                question: view.question,
                options: view.input.options.clone(),
            });
        }
    }
    for view in &vault_requests {
        if view.chat == chat && !view.saved && !view.declined && !view.expired && !view.answered {
            pending.push(Pending::Vault {
                request: view.request,
            });
        }
    }
    for view in state.runs.values() {
        if view.chat == chat
            && let Some(waiting) = &view.waiting
            && outbound::takeover_wait_pending(waiting)
            && let Some(request) = waiting.request
        {
            pending.push(Pending::Takeover {
                run: view.id,
                request,
            });
        }
    }
    if pending.len() == 1 {
        pending.pop()
    } else {
        None
    }
}

/// Answers every pending Approval in this Chat with Allow once.
///
/// Each Approval gets its own command id, so a retried message replays one
/// command per card instead of conflating them, and no card becomes a lasting
/// rule.
async fn allow_all(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    chat: Id,
) -> Result<(), ApiError> {
    let mut waiting = server
        .store
        .reader()
        .pending_approvals(Some(chat), false)
        .await
        .map_err(crate::commands::store_error)?;
    waiting.retain(|view| view.chat == chat && view.decided.is_none() && !view.expired);
    waiting.sort_by_key(|view| view.seq);
    let approvals: Vec<Id> = waiting.into_iter().map(|view| view.approval).collect();
    if approvals.is_empty() {
        reply(server, connection, "当前没有待批操作。").await;
        return Ok(());
    }
    let mut allowed = 0_usize;
    let mut failed = 0_usize;
    for approval in &approvals {
        let action = allow_all_action(*approval);
        let call = CommandCall::ApprovalDecide {
            approval: *approval,
            allow: true,
            lasting: false,
        };
        match execute(server, account, session, inbound, action.as_bytes(), call).await {
            Ok(_) => allowed += 1,
            Err(error) => {
                failed += 1;
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.allow_all_failed",
                    approval = %approval,
                    error = %error,
                    "one pending Approval could not be allowed"
                );
            }
        }
    }
    let text = if failed == 0 {
        format!("已一次性允许 {allowed} 项待批操作。")
    } else {
        format!("已一次性允许 {allowed} 项待批操作，{failed} 项未能完成。")
    };
    reply(server, connection, &text).await;
    Ok(())
}

/// Returns every Approval this Chat still waits on, oldest first.
#[cfg(test)]
fn pending_approvals(state: &crate::state::State, chat: Id) -> Vec<Id> {
    let mut waiting = state
        .approvals
        .iter()
        .filter(|view| view.chat == chat && view.decided.is_none() && !view.expired)
        .collect::<Vec<_>>();
    waiting.sort_by_key(|view| view.seq);
    waiting.into_iter().map(|view| view.approval).collect()
}

/// Returns the deterministic action seed of one `全部允许` answer, bound to
/// its Approval id so a retry after a partial commit never collides with an
/// earlier Approval's command id.
fn allow_all_action(approval: Id) -> String {
    format!("approval-allow-all-{approval}")
}

/// Maps a bare exact word to an Approval answer.
fn exact_approval_word(text: &str) -> Option<TagKind> {
    match text.trim().to_ascii_lowercase().as_str() {
        "1" | "允许" | "同意" | "可以" | "好" | "allow" => Some(TagKind::Allow),
        "2" | "总是允许" | "always" => Some(TagKind::Always),
        "0" | "拒绝" | "不用" | "取消" | "deny" => Some(TagKind::Deny),
        _ => None,
    }
}

/// Returns whether one text declines a takeover request.
fn declines_takeover(text: &str) -> bool {
    matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "0" | "暂不" | "skip"
    )
}

/// Returns whether one text declines a credential request.
fn declines_vault(text: &str) -> bool {
    matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "0" | "拒绝" | "decline"
    )
}

/// Answers or skips the Chat's waiting Question.
#[allow(clippy::too_many_arguments)]
async fn answer_question(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    question: Id,
    options: Option<&[String]>,
    text: &str,
    control: &ControlText,
) -> Result<(), ApiError> {
    let (decision, action, confirmation): (QuestionDecision, &[u8], &str) = match control {
        ControlText::Skip => (
            QuestionDecision::Skipped,
            b"question-skip",
            "已跳过该问题。",
        ),
        ControlText::Number(number)
            if *number >= 1
                && options.is_some_and(|options| (*number as usize) <= options.len()) =>
        {
            let index = *number as usize - 1;
            let text = options
                .and_then(|options| options.get(index))
                .cloned()
                .unwrap_or_default();
            (
                QuestionDecision::Answered {
                    text,
                    option: Some(index),
                },
                b"question-answer",
                "已提交你的选择。",
            )
        }
        _ => (
            QuestionDecision::Answered {
                text: text.to_owned(),
                option: None,
            },
            b"question-answer",
            "已提交你的回答。",
        ),
    };
    let call = CommandCall::QuestionDecide { question, decision };
    finish(
        server,
        connection,
        account,
        session,
        inbound,
        action,
        call,
        confirmation,
    )
    .await
}

/// Returns whether this Chat still has any waiting item.
async fn chat_waiting_exists(server: &SpaceServer, chat: Id) -> bool {
    let Ok(approvals) = server
        .store
        .reader()
        .pending_approvals(Some(chat), false)
        .await
    else {
        return true;
    };
    let Ok(vault_requests) = server
        .store
        .reader()
        .pending_vault_requests(None, Some(chat), false)
        .await
    else {
        return true;
    };
    let Ok(state) = server.state.read() else {
        return true;
    };
    approvals
        .iter()
        .any(|view| view.chat == chat && view.decided.is_none() && !view.expired)
        || state
            .questions
            .values()
            .any(|view| view.chat == chat && view.pending())
        || vault_requests.iter().any(|view| {
            view.chat == chat && !view.saved && !view.declined && !view.expired && !view.answered
        })
        || state.runs.values().any(|view| {
            view.chat == chat
                && view
                    .waiting
                    .as_ref()
                    .is_some_and(outbound::takeover_wait_pending)
        })
}

/// Returns the one waiting item this account may answer outside its Chat.
///
/// The target Bot's Chat's bare-answer rules run first; this fallback only
/// runs when that Chat has nothing waiting. Only Boards and Groups and the
/// target Chat itself are addressable: another Bot's private Chat and items
/// the channel never sends (Credential and Control requests outside the
/// target Chat) are not answered by a bare reply. Two or more answerable
/// items are ambiguous and answer `None`.
async fn unique_answerable_pending(
    server: &SpaceServer,
    account: Id,
    target_chat: Id,
) -> Option<Pending> {
    let approvals = server
        .store
        .reader()
        .pending_approvals(None, false)
        .await
        .ok()?;
    let vault_requests = server
        .store
        .reader()
        .pending_vault_requests(Some(account), None, false)
        .await
        .ok()?;
    let state = server.state.read().ok()?;
    unique_answerable_pending_with(&state, account, target_chat, &approvals, &vault_requests)
}

/// Returns the one pending item `account` may answer in any container.
#[cfg(test)]
fn unique_answerable_pending_in_state(
    state: &State,
    account: Id,
    target_chat: Id,
) -> Option<Pending> {
    let vault_requests: Vec<crate::state::VaultRequestView> =
        state.vault_requests.values().cloned().collect();
    unique_answerable_pending_with(
        state,
        account,
        target_chat,
        &state.approvals,
        &vault_requests,
    )
}

fn unique_answerable_pending_with(
    state: &State,
    account: Id,
    target_chat: Id,
    pending_approvals: &[crate::state::ApprovalView],
    pending_vault_requests: &[crate::state::VaultRequestView],
) -> Option<Pending> {
    let mut pending = Vec::new();
    for view in pending_approvals {
        if view.decided.is_some() || view.expired {
            continue;
        }
        if !addressable_conversation(state, view.chat, target_chat)
            || !matches!(
                state.container_kind(view.chat),
                Some(ContainerKind::Chat | ContainerKind::Group | ContainerKind::Board)
            )
        {
            continue;
        }
        if state.is_threaded_container(view.chat) && !state.reads_container(view.chat, account) {
            continue;
        }
        let Some(audience) = state.approval_audience(view, account) else {
            continue;
        };
        if !audience.can_answer {
            continue;
        }
        pending.push(Pending::Approval {
            approval: view.approval,
        });
    }
    for view in state.questions.values() {
        if !view.pending() {
            continue;
        }
        if !addressable_conversation(state, view.chat, target_chat) {
            continue;
        }
        let Some(run) = state.runs.get(&view.run) else {
            continue;
        };
        if run.status != RunStatus::Waiting || run.question != Some(view.question) {
            continue;
        }
        if state.question_refusal(view, account).is_some() {
            continue;
        }
        pending.push(Pending::Question {
            question: view.question,
            options: view.input.options.clone(),
        });
    }
    for view in pending_vault_requests {
        if !view.pending() || view.acting != account {
            continue;
        }
        if !target_chat_only(state, view.chat, target_chat) {
            continue;
        }
        if state.credential_refusal(view, account).is_some() {
            continue;
        }
        let waiting = state
            .runs
            .get(&view.run)
            .is_some_and(|run| run.active_wait() == Some(ActiveWait::VaultRequest(view.request)));
        if waiting {
            pending.push(Pending::Vault {
                request: view.request,
            });
        }
    }
    for view in state.runs.values() {
        if let Some(waiting) = &view.waiting
            && outbound::takeover_wait_pending(waiting)
            && target_chat_only(state, view.chat, target_chat)
            && state.takeover_refusal(view, account).is_none()
            && let Some(request) = waiting.request
        {
            pending.push(Pending::Takeover {
                run: view.id,
                request,
            });
        }
    }
    if pending.len() == 1 {
        pending.pop()
    } else {
        None
    }
}

/// Whether a bare reply may address one Conversation: the target Bot's Chat,
/// or a Board or Group. Another Bot's private Chat stays out of the fallback.
fn addressable_conversation(state: &State, chat: Id, target_chat: Id) -> bool {
    match state.container_kind(chat) {
        Some(ContainerKind::Chat) => chat == target_chat,
        Some(ContainerKind::Group | ContainerKind::Board) => true,
        None => false,
    }
}

/// Whether one waiting item belongs to the target Bot's Chat itself.
fn target_chat_only(state: &State, chat: Id, target_chat: Id) -> bool {
    state.container_kind(chat) == Some(ContainerKind::Chat) && chat == target_chat
}

/// Returns the Chat's active Run, when one works or waits.
fn active_run(server: &SpaceServer, chat: Id) -> Option<Id> {
    let state = server.state.read().ok()?;
    if let Some(run) = state.chats.get(&chat).and_then(|chat| chat.active_run) {
        return Some(run);
    }
    state
        .runs
        .values()
        .find(|run| {
            run.chat == chat
                && matches!(
                    run.status,
                    RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                )
        })
        .map(|run| run.id)
}

/// Builds the `/status` answer from live state.
async fn status_summary(
    server: &SpaceServer,
    connection: &ChannelConnection,
    account: Id,
    chat: Id,
    bot: Id,
) -> Result<String, ApiError> {
    let all_pending_approvals = server
        .store
        .reader()
        .pending_approvals(None, false)
        .await
        .map_err(crate::commands::store_error)?;
    let chat_pending_vaults = server
        .store
        .reader()
        .pending_vault_requests(None, Some(chat), false)
        .await
        .map_err(crate::commands::store_error)?;
    let attention = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot_name = state
            .bots
            .get(&bot)
            .map(|bot| bot.name.clone())
            .unwrap_or_else(|| "未知 Bot".to_owned());
        let chat_status = state
            .chats
            .get(&chat)
            .map(|view| view.status)
            .unwrap_or_default();
        let mut approvals: Vec<(neha::seq::Seq, Id, String)> = all_pending_approvals
            .iter()
            .filter(|view| view.chat == chat && view.decided.is_none() && !view.expired)
            .filter_map(|view| {
                let audience = state.approval_audience(view, account)?;
                audience
                    .can_answer
                    .then(|| (view.seq, view.approval, short(&audience.summary, 60)))
            })
            .collect();
        approvals.sort_by_key(|(seq, _, _)| *seq);
        let approvals = approvals
            .into_iter()
            .map(|(_, approval, summary)| (approval, summary))
            .collect();
        let mut questions: Vec<(neha::seq::Seq, Id, String)> = state
            .questions
            .values()
            .filter(|view| {
                view.chat == chat
                    && view.pending()
                    && state.question_refusal(view, account).is_none()
            })
            .map(|view| (view.seq, view.question, short(&view.input.text, 60)))
            .collect();
        questions.sort_by_key(|(seq, _, _)| *seq);
        let questions = questions
            .into_iter()
            .map(|(_, question, text)| (question, text))
            .collect();
        let takeovers = state
            .runs
            .values()
            .filter(|view| {
                view.chat == chat
                    && view
                        .waiting
                        .as_ref()
                        .is_some_and(outbound::takeover_wait_pending)
            })
            .map(|view| {
                (
                    view.id,
                    view.waiting
                        .as_ref()
                        .and_then(|waiting| waiting.text.clone())
                        .map(|text| short(&text, 60)),
                )
            })
            .collect();
        let vaults = chat_pending_vaults
            .iter()
            .filter(|view| {
                view.chat == chat
                    && !view.saved
                    && !view.declined
                    && !view.expired
                    && !view.answered
            })
            .map(|view| short(&view.label, 60))
            .collect();
        let mut other_approvals: Vec<(neha::seq::Seq, Id, Id, Id, Id, String)> = Vec::new();
        for view in &all_pending_approvals {
            if view.chat == chat || !state.is_threaded_container(view.chat) {
                continue;
            }
            if view.decided.is_some() || view.expired {
                continue;
            }
            if !state.reads_container(view.chat, account) {
                continue;
            }
            let Some(audience) = state.approval_audience(view, account) else {
                continue;
            };
            if !audience.can_answer {
                continue;
            }
            other_approvals.push((
                view.seq,
                view.approval,
                view.chat,
                view.run,
                view.bot,
                short(&audience.summary, 60),
            ));
        }
        other_approvals.sort_by_key(|entry| entry.0);
        let other_approvals = other_approvals
            .into_iter()
            .map(|(_, approval, chat, run, bot, summary)| (approval, chat, run, bot, summary))
            .collect();
        let mut other_questions: Vec<(neha::seq::Seq, Id, Id, Id, Id, String)> = Vec::new();
        for view in state.questions.values() {
            if view.chat == chat || !state.is_threaded_container(view.chat) || !view.pending() {
                continue;
            }
            let Some(run) = state.runs.get(&view.run) else {
                continue;
            };
            if run.status != RunStatus::Waiting || run.question != Some(view.question) {
                continue;
            }
            if state.question_refusal(view, account).is_some() {
                continue;
            }
            other_questions.push((
                view.seq,
                view.question,
                view.chat,
                view.run,
                view.bot,
                short(&view.input.text, 60),
            ));
        }
        other_questions.sort_by_key(|entry| entry.0);
        let other_questions = other_questions
            .into_iter()
            .map(|(_, question, chat, run, bot, text)| (question, chat, run, bot, text))
            .collect();
        ChatAttention {
            bot_name,
            chat_status,
            approvals,
            questions,
            takeovers,
            vaults,
            other_approvals,
            other_questions,
        }
    };
    let mut lines = Vec::new();
    lines.push(format!("目标 Bot：{}", attention.bot_name));
    lines.push(format!(
        "Chat 状态：{}",
        chat_status_label(attention.chat_status)
    ));
    if attention.approvals.is_empty() {
        lines.push("待批操作：无".to_owned());
    } else {
        lines.push(format!("待批操作：{} 个", attention.approvals.len()));
        for (approval, summary) in &attention.approvals {
            let tag = server
                .channels
                .tag_for_approval(connection.id, *approval)
                .await
                .unwrap_or_else(|| "#A?".to_owned());
            lines.push(format!("{tag} {summary}"));
        }
    }
    if attention.questions.is_empty() {
        lines.push("待回答提问：无".to_owned());
    } else {
        lines.push(format!("待回答提问：{} 个", attention.questions.len()));
        for (index, (question, text)) in attention.questions.iter().enumerate() {
            let tag = crate::channel::batch::question_tag(*question);
            lines.push(format!("{}. {tag} {text}", index + 1));
        }
    }
    if !attention.takeovers.is_empty() {
        lines.push(format!("等待你接管屏幕：{} 个", attention.takeovers.len()));
        for (run, text) in &attention.takeovers {
            match text {
                Some(text) if !text.is_empty() => lines.push(format!("{run} {text}")),
                _ => lines.push(format!("{run}")),
            }
        }
    }
    if !attention.vaults.is_empty() {
        lines.push(format!("待填写凭据：{} 个", attention.vaults.len()));
        for vault in &attention.vaults {
            lines.push(vault.clone());
        }
    }
    let other_total = attention.other_approvals.len() + attention.other_questions.len();
    if other_total > 0 {
        lines.push(format!("其它待处理：{other_total} 个"));
        for (approval, other_chat, run, other_bot, summary) in &attention.other_approvals {
            let tag = server
                .channels
                .tag_for_approval(connection.id, *approval)
                .await
                .unwrap_or_else(|| "#A?".to_owned());
            let source = outbound::container_source(server, *other_chat, *run, *other_bot).await;
            lines.push(format!("{tag} [{source}] {summary}"));
        }
        for (question, other_chat, run, other_bot, text) in &attention.other_questions {
            let tag = crate::channel::batch::question_tag(*question);
            let source = outbound::container_source(server, *other_chat, *run, *other_bot).await;
            lines.push(format!("{tag} [{source}] {text}"));
        }
    }
    Ok(lines.join("\n"))
}

/// Returns the Chinese label of one Chat state.
fn chat_status_label(status: ChatStatus) -> &'static str {
    match status {
        ChatStatus::Idle => "空闲",
        ChatStatus::Working => "运行中",
        ChatStatus::Waiting => "等待你处理",
        ChatStatus::Failed => "上次运行失败",
    }
}

/// Truncates one line of user-facing text.
fn short(text: &str, limit: usize) -> String {
    let mut characters = text.chars();
    let head = characters.by_ref().take(limit).collect::<String>();
    if characters.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Downloads the inbound Files, records them, and sends them with the text.
async fn send_message(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    chat: Id,
    text: &str,
) -> Result<(), ApiError> {
    let mut files = Vec::new();
    if !inbound.files.is_empty() {
        let context = server.command_context();
        if let Err(error) =
            crate::commands::admit_write_gate(&context, account.id, true, true).await
        {
            reply(server, connection, &format!("文件接收失败：{error}")).await;
            return Ok(());
        }
        files = download_files(server, connection, account, inbound, chat).await;
    }
    let mut body = text.to_owned();
    if let Some(quoted) = inbound
        .quoted_text
        .as_deref()
        .map(str::trim)
        .filter(|quoted| !quoted.is_empty())
    {
        body = format!("> 引用：{quoted}\n\n{body}");
    }
    let mut sent = 0_usize;
    if !files.is_empty() {
        let first = files[0];
        send_one(
            server,
            connection,
            account,
            session,
            inbound,
            chat,
            body,
            Some(first),
            b"send",
        )
        .await?;
        sent += 1;
        for (index, file) in files.iter().skip(1).enumerate() {
            let action = format!("send-file-{}", index + 2);
            send_one(
                server,
                connection,
                account,
                session,
                inbound,
                chat,
                String::new(),
                Some(*file),
                action.as_bytes(),
            )
            .await?;
            sent += 1;
        }
    } else if !body.trim().is_empty() {
        send_one(
            server, connection, account, session, inbound, chat, body, None, b"send",
        )
        .await?;
        sent += 1;
    }
    if sent == 0 {
        return Ok(());
    }
    if inbound
        .text
        .as_deref()
        .unwrap_or_default()
        .trim()
        .is_empty()
        && inbound.files.iter().any(|file| file.kind == "voice")
    {
        reply(server, connection, "（语音消息，已保存为文件）").await;
    }
    Ok(())
}

/// Downloads and records up to [`MAX_FILES`] inbound Files, in order.
async fn download_files(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    inbound: &ChannelInbound,
    chat: Id,
) -> Vec<Id> {
    let client = match server.channels.client(connection) {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.client_unavailable",
                connection = %connection.id,
                error = %error,
                "the channel client could not be built for an inbound File"
            );
            reply(server, connection, "文件接收失败。").await;
            return Vec::new();
        }
    };
    let mut files = Vec::new();
    for (index, file) in inbound.files.iter().take(MAX_FILES).enumerate() {
        let media = InboundMedia {
            kind: media_kind(&file.kind),
            name: file.name.clone(),
            url: file.url.clone(),
            aes_key: file.key,
            encrypted_size: None,
            plain_size: file.size,
        };
        let downloaded = match client.download(&media).await {
            Ok(downloaded) => downloaded,
            Err(error) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.download_failed",
                    connection = %connection.id,
                    error = %error,
                    "an inbound File could not be downloaded"
                );
                reply(server, connection, "文件接收失败。").await;
                continue;
            }
        };
        let name = file
            .name
            .clone()
            .or(downloaded.name.clone())
            .unwrap_or_else(|| default_file_name(&file.kind, index + 1));
        let upload = FileUpload {
            name,
            media_type: downloaded.media_type.clone(),
            bytes: downloaded.bytes.into(),
        };
        let prepared = match crate::commands::prepare_file(
            &server.state,
            &server.blobs,
            account.id,
            chat,
            upload,
        )
        .await
        {
            Ok(prepared) => prepared,
            Err(error) => {
                reply(server, connection, &format!("文件保存失败：{error}")).await;
                continue;
            }
        };
        let outcome = match crate::commands::record_prepared_file(
            server.store.as_ref(),
            &server.state,
            account.id,
            Author::User(account.id),
            chat,
            prepared,
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                reply(server, connection, &format!("文件保存失败：{error}")).await;
                continue;
            }
        };
        match serde_json::from_value::<FileSummary>(outcome.result) {
            Ok(file) => files.push(file.id),
            Err(error) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.file_result_invalid",
                    error = %error,
                    "a recorded File answered in an unexpected shape"
                );
            }
        }
    }
    files
}

/// Executes one Message send for the channel's Session.
#[allow(clippy::too_many_arguments)]
async fn send_one(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    chat: Id,
    text: String,
    file: Option<Id>,
    action: &[u8],
) -> Result<(), ApiError> {
    let call = CommandCall::MessageSend(MessageSend {
        chat,
        text,
        files: file.into_iter().collect(),
        file,
        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
    });
    match execute(server, account, session, inbound, action, call).await {
        Ok(_) => {
            tracing::debug!(
                target: "neha::channel",
                event = "channel.inbound.sent",
                connection = %connection.id,
                message = %inbound.message_id,
                "a channel message was recorded"
            );
            // The User just wrote, so the indicator must appear at once rather
            // than on the next heartbeat. It never blocks the delivery.
            outbound::trigger_typing(server, connection);
            Ok(())
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.inbound.send_failed",
                connection = %connection.id,
                message = %inbound.message_id,
                error = %error,
                "a channel message could not be recorded"
            );
            reply(server, connection, &format!("消息发送失败：{error}")).await;
            // A storage or availability failure is retryable; a rejected
            // command is not, so only the former fails the delivery.
            if matches!(
                error.code(),
                neha::error::ErrorCode::Internal | neha::error::ErrorCode::Unavailable
            ) {
                Err(error)
            } else {
                Ok(())
            }
        }
    }
}

/// Records every Run a channel Message started as channel-originated.
async fn record_origins(
    server: &SpaceServer,
    connection: Id,
    outcome: &Outcome,
) -> Result<(), crate::store::StoreError> {
    let Ok(result) = serde_json::from_value::<MessageSendResult>(outcome.result.clone()) else {
        return Ok(());
    };
    for target in &result.targets {
        server
            .store
            .record_channel_run_origin(target.run(), connection)
            .await?;
    }
    Ok(())
}

/// Maps one protocol media kind onto the channel-neutral kind.
fn media_kind(kind: &str) -> MediaKind {
    match kind {
        "image" => MediaKind::Image,
        "voice" => MediaKind::Voice,
        "video" => MediaKind::Video,
        _ => MediaKind::File,
    }
}

/// Returns the File name used when the protocol carried none.
fn default_file_name(kind: &str, index: usize) -> String {
    let extension = match kind {
        "image" => "jpg",
        "voice" => "silk",
        "video" => "mp4",
        _ => "bin",
    };
    format!("{kind}-{index}.{extension}")
}

#[cfg(test)]
mod tests {
    use crate::state::ApprovalView;

    use super::*;

    fn inbound(message_id: &str) -> ChannelInbound {
        ChannelInbound {
            connection: Id::new(),
            sender_id: "wx-user".to_owned(),
            message_id: message_id.to_owned(),
            text: Some("hello".to_owned()),
            files: Vec::new(),
            quoted_text: None,
            context_token: "context".to_owned(),
            received_at_ms: 1_700_000_000_000,
        }
    }

    fn attached_file() -> crate::channel::InboundFile {
        crate::channel::InboundFile {
            kind: "image".to_owned(),
            name: None,
            url: "https://cdn.example/1".to_owned(),
            key: None,
            size: None,
        }
    }

    #[test]
    fn controls_classify() {
        assert_eq!(classify_text("/stop"), ControlText::Stop);
        assert_eq!(classify_text(" /STOP "), ControlText::Stop);
        assert_eq!(classify_text("/status"), ControlText::Status);
        assert_eq!(classify_text("/help"), ControlText::Help);
        assert_eq!(classify_text("/skip"), ControlText::Skip);
        assert_eq!(classify_text("跳过"), ControlText::Skip);
        assert_eq!(classify_text("全部允许"), ControlText::AllowAll);
        assert_eq!(classify_text("allow all"), ControlText::AllowAll);
        assert_eq!(classify_text("ALLOW ALL"), ControlText::AllowAll);
    }

    #[test]
    fn tagged_answers_classify() {
        assert_eq!(
            classify_text("1 #A3"),
            ControlText::Tagged {
                kind: TagKind::Allow,
                tag: 3
            }
        );
        assert_eq!(
            classify_text("2 #A3"),
            ControlText::Tagged {
                kind: TagKind::Always,
                tag: 3
            }
        );
        assert_eq!(
            classify_text("0 #A3"),
            ControlText::Tagged {
                kind: TagKind::Deny,
                tag: 3
            }
        );
        assert_eq!(
            classify_text("允许 #A3"),
            ControlText::Tagged {
                kind: TagKind::Allow,
                tag: 3
            }
        );
        assert_eq!(
            classify_text("总是允许 #a3"),
            ControlText::Tagged {
                kind: TagKind::Always,
                tag: 3
            }
        );
        assert_eq!(
            classify_text("拒绝 #A3"),
            ControlText::Tagged {
                kind: TagKind::Deny,
                tag: 3
            }
        );
        assert_eq!(
            classify_text("allow #A12"),
            ControlText::Tagged {
                kind: TagKind::Allow,
                tag: 12
            }
        );
        assert_eq!(
            classify_text("always #A1"),
            ControlText::Tagged {
                kind: TagKind::Always,
                tag: 1
            }
        );
        assert_eq!(
            classify_text("deny #A4"),
            ControlText::Tagged {
                kind: TagKind::Deny,
                tag: 4
            }
        );
    }

    #[test]
    fn plain_text_and_numbers_classify() {
        assert_eq!(classify_text("3"), ControlText::Number(3));
        assert_eq!(classify_text(" 0 "), ControlText::Number(0));
        assert_eq!(classify_text("你好"), ControlText::Text);
        assert_eq!(classify_text("hello world"), ControlText::Text);
        assert_eq!(classify_text(""), ControlText::Text);
        assert_eq!(classify_text("   "), ControlText::Text);
        // A tag marker without a number is not a tagged answer.
        assert_eq!(classify_text("#A"), ControlText::Text);
        assert_eq!(classify_text("1 #A"), ControlText::Text);
        assert_eq!(classify_text("#A3"), ControlText::Text);
        assert_eq!(classify_text("3 #A3"), ControlText::Text);
        assert_eq!(classify_text("allow"), ControlText::Text);
    }

    #[test]
    fn a_generated_64_bit_tag_parses_back() {
        let tag = 7_707_600_624_730_209_436_u64;
        assert_eq!(
            classify_text(&format!("1 #A{tag}")),
            ControlText::Tagged {
                kind: TagKind::Allow,
                tag,
            }
        );
    }

    #[test]
    fn yes_and_no_are_plain_text() {
        // The contract lists no `yes`/`no` answers: they stay ordinary text.
        assert_eq!(classify_text("yes"), ControlText::Text);
        assert_eq!(classify_text("YES"), ControlText::Text);
        assert_eq!(classify_text("no"), ControlText::Text);
        assert_eq!(classify_text("yes #A1"), ControlText::Text);
        assert_eq!(classify_text("always allow #A1"), ControlText::Text);
        assert_eq!(exact_approval_word("yes"), None);
        assert_eq!(exact_approval_word("no"), None);
    }

    #[test]
    fn answer_words_match_the_contract() {
        assert_eq!(exact_approval_word("1"), Some(TagKind::Allow));
        assert_eq!(exact_approval_word(" 允许 "), Some(TagKind::Allow));
        assert_eq!(exact_approval_word("ALLOW"), Some(TagKind::Allow));
        assert_eq!(exact_approval_word("2"), Some(TagKind::Always));
        assert_eq!(exact_approval_word("总是允许"), Some(TagKind::Always));
        assert_eq!(exact_approval_word("Always"), Some(TagKind::Always));
        assert_eq!(exact_approval_word("0"), Some(TagKind::Deny));
        assert_eq!(exact_approval_word("拒绝"), Some(TagKind::Deny));
        assert_eq!(exact_approval_word("DENY"), Some(TagKind::Deny));
        // A takeover declines only with its own words.
        assert!(declines_takeover("0"));
        assert!(declines_takeover("暂不"));
        assert!(declines_takeover("SKIP"));
        assert!(!declines_takeover("不接管"));
        // A credential request declines only with its own words.
        assert!(declines_vault("0"));
        assert!(declines_vault("拒绝"));
        assert!(declines_vault("Decline"));
        assert!(!declines_vault("deny"));
    }

    #[test]
    fn attached_files_keep_their_text_as_a_caption() {
        // `1 #A1` with a File is a caption, never an Approval answer.
        let mut message = inbound("msg-attachment");
        message.text = Some("1 #A1".to_owned());
        message.files.push(attached_file());
        assert_eq!(read_inbound(&message), Reading::Caption);
        // The same text without a File is the tagged Approval answer.
        message.files.clear();
        assert_eq!(
            read_inbound(&message),
            Reading::Text(ControlText::Tagged {
                kind: TagKind::Allow,
                tag: 1
            })
        );
    }

    #[test]
    fn command_ids_are_stable_and_distinct_per_action() {
        let message = inbound("msg-1");
        assert_eq!(command_id(&message, b"send"), command_id(&message, b"send"));
        assert_ne!(
            command_id(&message, b"send"),
            command_id(&message, b"approval-allow")
        );
        assert_ne!(
            command_id(&message, b"approval-allow"),
            command_id(&message, b"approval-deny")
        );
        assert_ne!(
            command_id(&message, b"send"),
            command_id(&inbound("msg-2"), b"send")
        );
        // Every Approval in one `全部允许` answer gets its own command tied to
        // its Approval id, not its position in the pending list.
        let first = Id::new();
        let second = Id::new();
        assert_ne!(
            command_id(&message, allow_all_action(first).as_bytes()),
            command_id(&message, allow_all_action(second).as_bytes())
        );
        assert_eq!(
            command_id(&message, allow_all_action(first).as_bytes()),
            command_id(&message, allow_all_action(first).as_bytes())
        );
    }

    fn approval_view(
        chat: Id,
        approval: Id,
        seq: i64,
        decided: bool,
        expired: bool,
    ) -> ApprovalView {
        ApprovalView {
            approval,
            run: Id::new(),
            bot: Id::new(),
            computer: Id::new(),
            chat,
            thread: None,
            subagent_title: None,
            acting: Id::new(),
            action: Id::new(),
            index: 0,
            step: 1,
            call: "call-1".to_owned(),
            tool: "shell".to_owned(),
            arguments: serde_json::json!({"command": "pwd"}),
            summary: "run pwd".to_owned(),
            reason: neha::record::ApprovalReason::Rule,
            ambiguous: false,
            rule: None,
            lasting_scope: None,
            lasting_scope_display: None,
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            grant_folder: None,
            read_grant_folder: None,
            cwd: None,
            path_style: None,
            ssh_settings: None,
            transfer_from: None,
            transfer_from_settings: None,
            ssh_host_key_fingerprint: None,
            cautions: Vec::new(),
            decided: decided.then_some(true),
            expires_at: None,
            review_reason: None,
            expired,
            handoff: true,
            seq: neha::seq::Seq::from_i64(seq).unwrap(),
        }
    }

    #[test]
    fn allow_all_finds_every_pending_approval_of_one_chat_in_order() {
        let chat = Id::new();
        let other_chat = Id::new();
        let first = Id::new();
        let second = Id::new();
        let mut state = crate::state::State::default();
        // The second old card is decided or expired and must not be answered.
        state
            .approvals
            .push(approval_view(chat, first, 2, false, false));
        state
            .approvals
            .push(approval_view(chat, second, 1, false, false));
        state
            .approvals
            .push(approval_view(chat, Id::new(), 3, true, false));
        state
            .approvals
            .push(approval_view(chat, Id::new(), 4, false, true));
        state
            .approvals
            .push(approval_view(other_chat, Id::new(), 5, false, false));

        // Oldest first, so a partial failure still answers the earlier cards.
        assert_eq!(pending_approvals(&state, chat), vec![second, first]);
        assert!(pending_approvals(&state, other_chat).len() == 1);
        assert!(pending_approvals(&state, Id::new()).is_empty());
    }

    #[test]
    fn chinese_synonyms_answer_approvals_like_their_numeric_forms() {
        assert_eq!(
            classify_text("同意 #A3"),
            ControlText::Tagged {
                kind: TagKind::Allow,
                tag: 3
            }
        );
        assert_eq!(
            classify_text("可以 #A3"),
            ControlText::Tagged {
                kind: TagKind::Allow,
                tag: 3
            }
        );
        assert_eq!(
            classify_text("好 #A3"),
            ControlText::Tagged {
                kind: TagKind::Allow,
                tag: 3
            }
        );
        assert_eq!(
            classify_text("不用 #A3"),
            ControlText::Tagged {
                kind: TagKind::Deny,
                tag: 3
            }
        );
        assert_eq!(
            classify_text("取消 #A3"),
            ControlText::Tagged {
                kind: TagKind::Deny,
                tag: 3
            }
        );
        assert_eq!(
            classify_text("总是允许 #A3"),
            ControlText::Tagged {
                kind: TagKind::Always,
                tag: 3
            }
        );

        assert_eq!(exact_approval_word("同意"), Some(TagKind::Allow));
        assert_eq!(exact_approval_word("可以"), Some(TagKind::Allow));
        assert_eq!(exact_approval_word("好"), Some(TagKind::Allow));
        assert_eq!(exact_approval_word("不用"), Some(TagKind::Deny));
        assert_eq!(exact_approval_word("取消"), Some(TagKind::Deny));
        assert_eq!(exact_approval_word("总是允许"), Some(TagKind::Always));
        assert_eq!(exact_approval_word("yes"), None);
        assert_eq!(exact_approval_word("no"), None);
        // The unsupported English words stay plain text even with a tag.
        assert_eq!(classify_text("yes #A1"), ControlText::Text);
        assert_eq!(classify_text("no #A1"), ControlText::Text);
    }

    #[test]
    fn a_question_tag_parses_any_answer_before_it() {
        assert_eq!(
            classify_text("1 #Q1A2B3C4D"),
            ControlText::TaggedQuestion {
                tag: "1a2b3c4d".to_owned(),
                answer: "1".to_owned(),
            }
        );
        assert_eq!(
            classify_text("/skip #q1a2b3c4d"),
            ControlText::TaggedQuestion {
                tag: "1a2b3c4d".to_owned(),
                answer: "/skip".to_owned(),
            }
        );
        assert_eq!(
            classify_text("跳过 #Q1a2b3c4d"),
            ControlText::TaggedQuestion {
                tag: "1a2b3c4d".to_owned(),
                answer: "跳过".to_owned(),
            }
        );
        assert_eq!(
            classify_text("部署到生产环境 #Q1a2b3c4d"),
            ControlText::TaggedQuestion {
                tag: "1a2b3c4d".to_owned(),
                answer: "部署到生产环境".to_owned(),
            }
        );
        // A tag without an answer, a malformed tag, or a short tag stays text.
        assert_eq!(classify_text("#Q1a2b3c4d"), ControlText::Text);
        assert_eq!(classify_text("1 #Q1a2b"), ControlText::Text);
        assert_eq!(classify_text("1 #Q1a2b3c4g"), ControlText::Text);
    }

    fn chat_question_state() -> (State, Id, Id, Id, Id, Id, Id) {
        use crate::commands::fixtures::{bot_view, private_chat, run_view};
        let bot = bot_view();
        let owner = bot.owner;
        let other = Id::new();
        let chat = bot.chat;
        let run = Id::new();
        let question = Id::new();
        let mut state = State::default();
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
        state.bots.insert(bot.id, bot.clone());
        state.chats.insert(chat, private_chat(&bot));
        let mut run_view = run_view(None);
        run_view.id = run;
        run_view.chat = chat;
        run_view.bot = bot.id;
        run_view.acting = owner;
        run_view.status = RunStatus::Waiting;
        run_view.question = Some(question);
        state.runs.insert(run, run_view);
        state.questions.insert(
            question,
            crate::state::QuestionView {
                question,
                message: Id::new(),
                run,
                chat,
                bot: bot.id,
                acting: owner,
                step: 1,
                index: 0,
                call: "call-q".to_owned(),
                input: neha::record::QuestionInput {
                    text: "Which region?".to_owned(),
                    options: Some(vec!["EU".to_owned(), "US".to_owned()]),
                    detail: None,
                },
                decision: None,
                answer: None,
                expired: false,
                closed: false,
                expires_at: None,
                seq: neha::seq::Seq::from_i64(2).unwrap(),
            },
        );
        (state, owner, other, bot.id, chat, run, question)
    }

    #[test]
    fn a_question_tag_matches_only_answerable_pending_questions() {
        let (mut state, owner, other, _bot, _chat, _run, question) = chat_question_state();
        let tag = crate::channel::batch::question_tag_hex(question);
        assert_eq!(
            crate::channel::batch::question_tag(question),
            format!("#Q{tag}")
        );
        match tagged_question_match(&state, owner, &tag) {
            TaggedQuestionMatch::Found {
                question: found,
                options,
            } => {
                assert_eq!(found, question);
                assert_eq!(options, Some(vec!["EU".to_owned(), "US".to_owned()]));
            }
            _ => panic!("the owner should match the pending Question"),
        }
        // Another User's tag lookup never reveals a Chat Question as answerable.
        assert!(matches!(
            tagged_question_match(&state, other, &tag),
            TaggedQuestionMatch::Handled
        ));
        let missing = crate::channel::batch::question_tag_hex(Id::new());
        assert!(matches!(
            tagged_question_match(&state, owner, &missing),
            TaggedQuestionMatch::Missing
        ));
        // Once decided, the same tag reports the Question as handled.
        state.questions.get_mut(&question).unwrap().decision =
            Some(neha::record::QuestionDecision::Skipped);
        assert!(matches!(
            tagged_question_match(&state, owner, &tag),
            TaggedQuestionMatch::Handled
        ));
    }

    #[test]
    fn tagged_approvals_resolve_across_chats_and_never_leak_into_allow_all() {
        let chat = Id::new();
        let board = Id::new();
        let board_approval = Id::new();
        let mut state = State::default();
        state
            .approvals
            .push(approval_view(chat, Id::new(), 1, false, false));
        state
            .approvals
            .push(approval_view(board, board_approval, 2, false, false));
        // A persisted connection tag resolves to the Board Approval regardless
        // of the Chat it came from; `全部允许` stays scoped to this Chat.
        assert!(approval_waiting(&state, board_approval));
        assert!(!pending_approvals(&state, chat).contains(&board_approval));
        assert_eq!(pending_approvals(&state, board), vec![board_approval]);
    }

    #[test]
    fn a_bare_reply_addresses_only_the_target_chat_or_a_shared_item() {
        let (mut state, owner, _other, bot, chat, _run, question) = chat_question_state();
        match unique_answerable_pending_in_state(&state, owner, chat) {
            Some(Pending::Question {
                question: found, ..
            }) => assert_eq!(found, question),
            _ => panic!("the one pending target-Chat Question should be bare-answerable"),
        }
        // A Question in another Bot's private Chat is never bare-answerable and
        // does not make the target Chat's single Question ambiguous.
        let second_chat = Id::new();
        let second_run = Id::new();
        let second_question = Id::new();
        state.chats.insert(
            second_chat,
            crate::state::ChatView {
                id: second_chat,
                owner,
                bot,
                status: ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
            },
        );
        let mut run_view = crate::commands::fixtures::run_view(None);
        run_view.id = second_run;
        run_view.chat = second_chat;
        run_view.bot = bot;
        run_view.acting = owner;
        run_view.status = RunStatus::Waiting;
        run_view.question = Some(second_question);
        state.runs.insert(second_run, run_view);
        state.questions.insert(
            second_question,
            crate::state::QuestionView {
                question: second_question,
                message: Id::new(),
                run: second_run,
                chat: second_chat,
                bot,
                acting: owner,
                step: 1,
                index: 0,
                call: "call-q2".to_owned(),
                input: neha::record::QuestionInput {
                    text: "Second?".to_owned(),
                    options: None,
                    detail: None,
                },
                decision: None,
                answer: None,
                expired: false,
                closed: false,
                expires_at: None,
                seq: neha::seq::Seq::from_i64(3).unwrap(),
            },
        );
        match unique_answerable_pending_in_state(&state, owner, chat) {
            Some(Pending::Question {
                question: found, ..
            }) => assert_eq!(found, question),
            _ => panic!("another Bot's private Chat stays outside the bare reply"),
        }
        assert!(
            unique_answerable_pending_in_state(&state, owner, Id::new()).is_none(),
            "two private Chats are not cross-container bare-answerable"
        );
        // A second pending Question in the target Chat makes a bare reply
        // ambiguous; the card's tag is then required.
        let third_run = Id::new();
        let third_question = Id::new();
        let mut run_view = crate::commands::fixtures::run_view(None);
        run_view.id = third_run;
        run_view.chat = chat;
        run_view.bot = bot;
        run_view.acting = owner;
        run_view.status = RunStatus::Waiting;
        run_view.question = Some(third_question);
        state.runs.insert(third_run, run_view);
        state.questions.insert(
            third_question,
            crate::state::QuestionView {
                question: third_question,
                message: Id::new(),
                run: third_run,
                chat,
                bot,
                acting: owner,
                step: 1,
                index: 0,
                call: "call-q3".to_owned(),
                input: neha::record::QuestionInput {
                    text: "Third?".to_owned(),
                    options: None,
                    detail: None,
                },
                decision: None,
                answer: None,
                expired: false,
                closed: false,
                expires_at: None,
                seq: neha::seq::Seq::from_i64(4).unwrap(),
            },
        );
        assert!(unique_answerable_pending_in_state(&state, owner, chat).is_none());
    }
}
