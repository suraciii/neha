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
use neha::record::{
    Author, MAX_MESSAGE_FILES, QuestionAnswer, QuestionInput, RunStatus, SkillSaveCardReference,
    SkillSaveCardState,
};
use neha::surface::{
    CommandCall, DispatchTarget, FileSummary, MessageSend, MessageSendResult, SkillDraftConfirm,
    SkillDraftDismiss,
};
use neha_channel::telegram::{InlineKeyboard, parse_file_url};
use neha_channel::{ChannelKind, InboundMedia, MediaKind};

use super::SpaceServer;
use super::channel_outbound as outbound;
use crate::channel::batch::{
    control_request_tag, parse_control_request_tag_token, parse_skill_draft_tag_token,
    parse_vault_tag_token, short_id_hex, vault_tag,
};
use crate::channel::copy::{self, ChannelLocale};
use crate::channel::{
    ChannelCallback, ChannelConnection, ChannelInbound, ChannelStatus, DeliveredCard,
    DeliveredCardKind,
};
use crate::commands::{FileUpload, Outcome};
use crate::error::ApiError;
use crate::identity::{Account, Session};
use neha_record::state::waits::{ActiveWait, WaitSlots};
use neha_record::state::{ChatStatus, ContainerKind, State, StateAccess};

/// The most Files one inbound message may hand to the Space.
const MAX_FILES: usize = MAX_MESSAGE_FILES;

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
    /// A decline addressed to one Vault credential request by `#V<8hex>`.
    TaggedVaultDecline {
        /// The lowercase hex tag without the `#V` prefix.
        tag: String,
    },
    /// A decline addressed to one Takeover request by `#T<8hex>`.
    TaggedControlRequestDecline {
        /// The lowercase hex tag without the `#T` prefix.
        tag: String,
    },
    /// A save (`1`) or dismiss (`0`) addressed to one pending Skill draft by
    /// `#S<8hex>`.
    TaggedSkillDraft {
        /// Whether the User saves the draft or dismisses it.
        save: bool,
        /// The lowercase hex tag without the `#S` prefix.
        tag: String,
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
#[derive(Debug)]
enum Pending {
    /// An Approval that waits.
    Approval { approval: Id },
    /// A pending Question, which any text answers.
    Question {
        question: Id,
        options: Option<Vec<String>>,
        /// Only a single-choice Question maps a bare number to an option.
        single_choice: bool,
    },
    /// A control request.
    ControlRequest { run: Id, request: Id },
    /// A credential request.
    Vault { request: Id },
}

/// What a bare reply (one without an `#A`/`#Q`/`#V`/`#T` tag) may answer right now.
#[derive(Debug)]
enum BareReply {
    /// No delivered waiting card is still pending for this connection.
    None,
    /// Exactly one delivered card waits, in another Bot's private Chat: a bare
    /// reply is an ordinary Chat message and never settles it.
    CrossContainer,
    /// Exactly one delivered card waits in a Board or Group while the target
    /// Chat has nothing pending: a bare reply settles it.
    SharedContainer(Pending),
    /// Exactly one delivered card waits in the target Chat.
    TargetChat(Pending),
    /// Two or more delivered cards still wait: only a numbered tag is safe.
    Ambiguous,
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
    queued: usize,
    busy_elsewhere: bool,
    approvals: Vec<(Id, String)>,
    questions: Vec<(Id, String)>,
    takeovers: Vec<(Id, Option<Id>, Option<String>)>,
    vaults: Vec<(Id, String)>,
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
    server
        .channels
        .record_inbound_language(connection.id, inbound.language_code.as_deref());
    // The reply needs the context this message just recorded, so read the
    // connection state back after the write instead of answering with the
    // pre-message snapshot.
    if let Some(updated) = server.channels.connection(connection.id) {
        connection = updated;
    }
    let account = server.plane.acting_account(connection.user_id)?;
    let locale = server.channels.resolve_locale(&connection, None).await;
    if connection.kind == ChannelKind::Weixin
        && let Err(error) = deliver_missed_notices(server, &connection, locale).await
    {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.missed_notices.delivery_failed",
            connection = %connection.id,
            error = %error,
            "a missed-notice digest could not be delivered; it stays queued for the next message"
        );
    }
    let now = crate::channel::now_micros();
    let session = Session {
        id: Id::new(),
        kind: "channel".to_owned(),
        name: match connection.kind {
            ChannelKind::Weixin => "WeChat".to_owned(),
            ChannelKind::Telegram => "Telegram".to_owned(),
        },
        created_at: now,
        last_seen: now,
        credential_source: None,
        // The connection kind is the one authority for a Message's origin
        // attribution; nothing on the Wire may name it.
        channel_kind: Some(match connection.kind {
            ChannelKind::Weixin => neha::record::MessageSourceChannel::Weixin,
            ChannelKind::Telegram => neha::record::MessageSourceChannel::Telegram,
        }),
    };
    tracing::debug!(
        target: "neha::channel",
        event = "channel.inbound.received",
        connection = %connection.id,
        kind = connection.kind.as_str(),
        message = %inbound.message_id,
        files = inbound.files.len(),
        has_callback = inbound.callback.is_some(),
        "a channel message entered the Space"
    );
    if let Some(callback) = inbound.callback.as_ref() {
        return handle_callback(
            server,
            &connection,
            &account,
            &session,
            &inbound,
            callback,
            locale,
        )
        .await;
    }
    let target_bot = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        connection.target_bot(&state)
    };
    let Some(bot) = target_bot else {
        reply(server, &connection, copy::no_target_bot(locale)).await;
        return Ok(());
    };
    let Some(chat) = (match chat_for(server, bot, account.id) {
        Some(chat) => Some(chat),
        None => open_chat(server, &connection, &account, &session, &inbound, bot).await,
    }) else {
        reply(server, &connection, copy::target_bot_unavailable(locale)).await;
        return Ok(());
    };
    dispatch(
        server,
        &connection,
        &account,
        &session,
        &inbound,
        bot,
        chat,
        locale,
    )
    .await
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
    if let Some(tag) = parse_tagged_vault_decline(text) {
        return ControlText::TaggedVaultDecline { tag };
    }
    if let Some(tag) = parse_tagged_takeover_decline(text) {
        return ControlText::TaggedControlRequestDecline { tag };
    }
    if let Some((save, tag)) = parse_tagged_skill_draft(text) {
        return ControlText::TaggedSkillDraft { save, tag };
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

/// Parses `0 #V<8hex>`, `#V<8hex> 0`, `拒绝 #V<8hex>`, or `#V<8hex> decline`.
fn parse_tagged_vault_decline(text: &str) -> Option<String> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.len() != 2 {
        return None;
    }
    if let Some(tag) = parse_vault_tag_token(tokens[1])
        && declines_vault(tokens[0])
    {
        return Some(tag);
    }
    if let Some(tag) = parse_vault_tag_token(tokens[0])
        && declines_vault(tokens[1])
    {
        return Some(tag);
    }
    None
}

/// Parses `0 #T<8hex>`, `#T<8hex> 0`, `暂不 #T<8hex>`, or `#T<8hex> skip`.
fn parse_tagged_takeover_decline(text: &str) -> Option<String> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.len() != 2 {
        return None;
    }
    if let Some(tag) = parse_control_request_tag_token(tokens[1])
        && declines_control_request(tokens[0])
    {
        return Some(tag);
    }
    if let Some(tag) = parse_control_request_tag_token(tokens[0])
        && declines_control_request(tokens[1])
    {
        return Some(tag);
    }
    None
}

/// Parses `1 #S<8hex>` / `0 #S<8hex>`, in either order, into whether the
/// Skill draft is saved or dismissed and its lowercase tag.
fn parse_tagged_skill_draft(text: &str) -> Option<(bool, String)> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.len() != 2 {
        return None;
    }
    let action = |token: &str| match token.to_ascii_lowercase().as_str() {
        "1" | "保存" | "save" => Some(true),
        "0" | "取消" | "cancel" | "dismiss" => Some(false),
        _ => None,
    };
    if let Some(tag) = parse_skill_draft_tag_token(tokens[1])
        && let Some(save) = action(tokens[0])
    {
        return Some((save, tag));
    }
    if let Some(tag) = parse_skill_draft_tag_token(tokens[0])
        && let Some(save) = action(tokens[1])
    {
        return Some((save, tag));
    }
    None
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

/// Sends the missed-notice digest and removes only the rows it included after
/// the send succeeds, so a failed reply retries on the next inbound message.
async fn deliver_missed_notices(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    if connection.kind != ChannelKind::Weixin {
        return Ok(());
    }
    // Hold the per-connection send guard across read, send, and delete so two
    // concurrent inbound deliveries cannot both send the same digest.
    let _send = server.channels.lock_send(connection.id).await;
    let missed = server.channels.missed_notices(connection.id).await;
    if missed.is_empty() {
        return Ok(());
    }
    let ids: Vec<Id> = missed.iter().map(|notice| notice.id).collect();
    let summaries: Vec<String> = missed.into_iter().map(|notice| notice.summary).collect();
    let digest = copy::missed_notices_digest(locale, &summaries);
    outbound::send_text_inner(server, connection, &digest).await?;
    server
        .channels
        .delete_missed_notices(connection.id, &ids)
        .await;
    Ok(())
}

/// Sends one reply, returning the delivery error to callers that retry.
async fn send_channel_text(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    text: &str,
) -> Result<(), ApiError> {
    if text.trim().is_empty() {
        return Ok(());
    }
    outbound::send_text(server, connection, text).await
}

/// Delivers one reply, logging a delivery failure instead of failing the input.
async fn reply(server: &Arc<SpaceServer>, connection: &ChannelConnection, text: &str) {
    if let Err(error) = send_channel_text(server, connection, text).await {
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

/// Handles one Telegram Inline Keyboard `callback_query`: immediately
/// acknowledges the button spinner, executes the decision idempotently, and
/// edits the original Telegram message in place to clear its keyboard.
#[allow(clippy::too_many_arguments)]
async fn handle_callback(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    callback: &ChannelCallback,
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    let client = match server.channels.telegram_client(connection) {
        Ok(client) => client,
        Err(_) => return Ok(()),
    };
    let parsed = parse_callback_data(&callback.data);
    let settled_card: Option<(crate::channel::service::DeliveredCardKind, Id)> = match parsed {
        Some(CallbackAction::Approval { approval, .. }) => Some((
            crate::channel::service::DeliveredCardKind::Approval,
            approval,
        )),
        Some(CallbackAction::QuestionOption { question, .. })
        | Some(CallbackAction::QuestionSkip { question }) => Some((
            crate::channel::service::DeliveredCardKind::Question,
            question,
        )),
        Some(CallbackAction::ControlRequestDecline { request }) => Some((
            crate::channel::service::DeliveredCardKind::ControlRequest,
            request,
        )),
        Some(CallbackAction::VaultDecline { request }) => {
            Some((crate::channel::service::DeliveredCardKind::Vault, request))
        }
        None => None,
    };
    // Claim this connection's delivered-card row BEFORE running `execute(...)`
    // so the broadcast settle hook cannot race and double-edit the same card.
    // If the action leaves the keyboard intact (e.g. failure or unsupported
    // `Always`), we restore the row below.
    let taken_card = match settled_card {
        Some((kind, card_id)) => {
            server
                .channels
                .take_delivered_card_for_connection(connection.id, kind, card_id)
                .await
        }
        None => None,
    };
    let (outcome_text, clear_keyboard): (String, bool) = match parsed {
        Some(CallbackAction::Approval { approval, kind }) => {
            if !approval_pending(server, approval).await {
                (copy::callback_already_settled(locale).to_owned(), true)
            } else if kind == TagKind::Always && !approval_supports_lasting(server, approval).await
            {
                // Keep the still-valid Allow Once / Deny buttons intact.
                (copy::approval_lasting_unsupported(locale).to_owned(), false)
            } else {
                let (allow, lasting, action, done_msg): (bool, bool, &[u8], &str) = match kind {
                    TagKind::Allow => (
                        true,
                        false,
                        b"cb-approval-allow",
                        copy::approval_allowed(locale),
                    ),
                    TagKind::Always => (
                        true,
                        true,
                        b"cb-approval-always",
                        copy::approval_always_allowed(locale),
                    ),
                    TagKind::Deny => (
                        false,
                        false,
                        b"cb-approval-deny",
                        copy::approval_denied(locale),
                    ),
                };
                match execute(
                    server,
                    account,
                    session,
                    inbound,
                    action,
                    CommandCall::ApprovalDecide {
                        approval,
                        allow,
                        lasting,
                        outgoing_draft: None,
                    },
                )
                .await
                {
                    Ok(_) => (done_msg.to_owned(), true),
                    Err(error) => (copy::action_not_completed(locale, &error), false),
                }
            }
        }
        Some(CallbackAction::QuestionOption { question, index }) => {
            let option_text = server.state.read().ok().and_then(|state| {
                let view = state.questions.get(&question)?;
                if !view.pending() || !state.question_audience(view, account.id).direct {
                    return None;
                }
                let run = state.runs.get(&view.run)?;
                if run.status != RunStatus::Waiting || run.question != Some(view.question) {
                    return None;
                }
                single_choice_option(&view.input, index).map(str::to_owned)
            });
            match option_text {
                Some(text) => match execute(
                    server,
                    account,
                    session,
                    inbound,
                    b"cb-question-answer",
                    CommandCall::QuestionDecide {
                        question,
                        decision: QuestionAnswer::Answered {
                            text: text.clone(),
                            option: Some(index),
                            options: None,
                            answers: None,
                        },
                    },
                )
                .await
                {
                    Ok(_) => (
                        format!("{} ({text})", copy::question_choice_submitted(locale)),
                        true,
                    ),
                    Err(error) => (copy::action_not_completed(locale, &error), false),
                },
                None => (copy::callback_already_settled(locale).to_owned(), true),
            }
        }
        Some(CallbackAction::QuestionSkip { question }) => {
            let pending = server.state.read().ok().is_some_and(|state| {
                state.questions.get(&question).is_some_and(|view| {
                    view.pending()
                        && state.question_audience(view, account.id).direct
                        && state.runs.get(&view.run).is_some_and(|run| {
                            run.status == RunStatus::Waiting && run.question == Some(view.question)
                        })
                })
            });
            if !pending {
                (copy::callback_already_settled(locale).to_owned(), true)
            } else {
                match execute(
                    server,
                    account,
                    session,
                    inbound,
                    b"cb-question-skip",
                    CommandCall::QuestionDecide {
                        question,
                        decision: QuestionAnswer::Skipped,
                    },
                )
                .await
                {
                    Ok(_) => (copy::question_skipped(locale).to_owned(), true),
                    Err(error) => (copy::action_not_completed(locale, &error), false),
                }
            }
        }
        Some(CallbackAction::ControlRequestDecline { request }) => {
            let run_id = server.state.read().ok().and_then(|state| {
                state
                    .runs
                    .values()
                    .find(|run| {
                        run.waiting.as_ref().is_some_and(|w| {
                            outbound::control_request_wait_pending(w) && w.request == Some(request)
                        }) && state.control_request_refusal(run, account.id).is_none()
                    })
                    .map(|run| run.id)
            });
            match run_id {
                Some(run) => match execute(
                    server,
                    account,
                    session,
                    inbound,
                    b"cb-takeover-decline",
                    CommandCall::ControlDecide {
                        run,
                        request,
                        take_control: false,
                        handled: None,
                    },
                )
                .await
                {
                    Ok(_) => (copy::control_request_declined(locale).to_owned(), true),
                    Err(error) => (copy::action_not_completed(locale, &error), false),
                },
                None => (copy::callback_already_settled(locale).to_owned(), true),
            }
        }
        Some(CallbackAction::VaultDecline { request }) => {
            let pending = server
                .store
                .reader()
                .vault_request(request)
                .await
                .ok()
                .flatten()
                .is_some_and(|view| view.pending() && view.acting == account.id);
            if !pending {
                (copy::callback_already_settled(locale).to_owned(), true)
            } else {
                match execute(
                    server,
                    account,
                    session,
                    inbound,
                    b"cb-vault-decline",
                    CommandCall::VaultDecline { request },
                )
                .await
                {
                    Ok(_) => (copy::vault_declined(locale).to_owned(), true),
                    Err(error) => (copy::action_not_completed(locale, &error), false),
                }
            }
        }
        None => (copy::callback_already_settled(locale).to_owned(), true),
    };

    let _ = client
        .answer_callback_query(&callback.callback_query_id, Some(&outcome_text))
        .await;
    if clear_keyboard {
        if let Ok(message_id) = callback.external_message_id.parse::<i64>() {
            let _send = server.channels.lock_send(connection.id).await;
            let _ = client
                .edit_message_text(
                    &connection.external_user_id,
                    message_id,
                    &outcome_text,
                    Some(&InlineKeyboard::empty()),
                )
                .await;
        }
    } else if let Some(row) = taken_card {
        server.channels.restore_delivered_card(row).await;
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum CallbackAction {
    Approval { approval: Id, kind: TagKind },
    QuestionOption { question: Id, index: usize },
    QuestionSkip { question: Id },
    ControlRequestDecline { request: Id },
    VaultDecline { request: Id },
}

fn parse_callback_data(data: &str) -> Option<CallbackAction> {
    let mut parts = data.split(':');
    let prefix = parts.next()?;
    let id_str = parts.next()?;
    let action = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let id: Id = id_str.parse().ok()?;
    match (prefix, action) {
        ("a", "1") => Some(CallbackAction::Approval {
            approval: id,
            kind: TagKind::Allow,
        }),
        ("a", "2") => Some(CallbackAction::Approval {
            approval: id,
            kind: TagKind::Always,
        }),
        ("a", "0") => Some(CallbackAction::Approval {
            approval: id,
            kind: TagKind::Deny,
        }),
        ("q", "s") => Some(CallbackAction::QuestionSkip { question: id }),
        ("q", idx) => {
            let index = idx.parse::<usize>().ok()?;
            Some(CallbackAction::QuestionOption {
                question: id,
                index,
            })
        }
        ("t", "0") => Some(CallbackAction::ControlRequestDecline { request: id }),
        ("v", "0") => Some(CallbackAction::VaultDecline { request: id }),
        _ => None,
    }
}

/// Routes one inbound message that passed the connection checks.
#[allow(clippy::too_many_arguments)]
async fn dispatch(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    bot: Id,
    chat: Id,
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    let text = inbound.text.as_deref().unwrap_or_default().trim();
    let control = match read_inbound(inbound) {
        Reading::Caption => {
            return send_message(
                server, connection, account, session, inbound, chat, text, locale,
            )
            .await;
        }
        Reading::Text(control) => control,
    };
    match &control {
        ControlText::Stop => {
            return stop_run(server, connection, account, session, inbound, chat, locale).await;
        }
        ControlText::Status => {
            match status_summary(server, connection, account.id, chat, bot, locale).await {
                Ok(summary) => reply(server, connection, &summary).await,
                Err(error) => {
                    reply(
                        server,
                        connection,
                        &copy::status_read_failed(locale, &error),
                    )
                    .await
                }
            }
            return Ok(());
        }
        ControlText::Help => {
            reply(server, connection, copy::help_text(locale, connection.kind)).await;
            return Ok(());
        }
        ControlText::Tagged { kind, tag } => {
            return decide_tagged(
                server, connection, account, session, inbound, *kind, *tag, locale,
            )
            .await;
        }
        ControlText::TaggedQuestion { tag, answer } => {
            return answer_tagged_question(
                server, connection, account, session, inbound, tag, answer, locale,
            )
            .await;
        }
        ControlText::TaggedVaultDecline { tag } => {
            return decline_tagged_vault(
                server, connection, account, session, inbound, tag, locale,
            )
            .await;
        }
        ControlText::TaggedControlRequestDecline { tag } => {
            return decline_tagged_takeover(
                server, connection, account, session, inbound, tag, locale,
            )
            .await;
        }
        ControlText::TaggedSkillDraft { save, tag } => {
            return decide_tagged_skill(
                server, connection, account, session, inbound, chat, *save, tag, locale,
            )
            .await;
        }
        ControlText::AllowAll => {
            return allow_all(server, connection, account, session, inbound, chat, locale).await;
        }
        ControlText::Skip | ControlText::Number(_) | ControlText::Text => {}
    }
    if !text.is_empty() {
        match bare_reply(server, connection, account.id, chat).await {
            BareReply::None | BareReply::CrossContainer => {}
            BareReply::Ambiguous => {
                reply(server, connection, copy::ambiguous_reply(locale)).await;
                return Ok(());
            }
            BareReply::TargetChat(pending) | BareReply::SharedContainer(pending) => {
                if settle_pending(
                    server, connection, account, session, inbound, pending, text, &control, locale,
                )
                .await?
                {
                    return Ok(());
                }
            }
        }
    }
    send_message(
        server, connection, account, session, inbound, chat, text, locale,
    )
    .await
}

/// Declines one Vault credential request addressed by `#V<8hex>`.
#[allow(clippy::too_many_arguments)]
async fn decline_tagged_vault(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    tag: &str,
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    let tag_text = format!("#V{tag}");
    let pending = server
        .store
        .reader()
        .pending_vault_requests(Some(account.id), None, false)
        .await
        .map_err(crate::commands::store_error)?;
    let mut matched = None;
    let mut known_settled = false;
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        for view in &pending {
            if short_id_hex(view.request) != tag {
                continue;
            }
            if state.credential_refusal(view, account.id).is_some() {
                continue;
            }
            if !view.pending()
                || state.runs.get(&view.run).and_then(|run| run.active_wait())
                    != Some(ActiveWait::VaultRequest(view.request))
            {
                known_settled = true;
                continue;
            }
            matched = Some(view.request);
            break;
        }
    }
    let Some(request) = matched else {
        let msg = if known_settled {
            copy::vault_tag_handled(locale, &tag_text)
        } else {
            copy::vault_tag_missing(locale, &tag_text)
        };
        reply(server, connection, &msg).await;
        return Ok(());
    };
    finish(
        server,
        connection,
        account,
        session,
        inbound,
        b"vault-decline",
        CommandCall::VaultDecline { request },
        copy::vault_declined(locale),
        locale,
    )
    .await
}

/// Saves or dismisses one pending Skill draft addressed by `#S<8hex>`.
///
/// The tag is matched against the latest `skill_save` Card in this Chat, and
/// only a Card whose latest state is still pending runs a command. A stale or
/// already settled draft gets a receipt instead of a retry.
#[allow(clippy::too_many_arguments)]
async fn decide_tagged_skill(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    chat: Id,
    save: bool,
    tag: &str,
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    let tag_text = format!("#S{tag}");
    let card = crate::commands::skill_save::latest_card_by_tag(&server.store, chat, tag).await?;
    let reference = match skill_draft_match(card) {
        SkillDraftMatch::Pending(reference) => *reference,
        SkillDraftMatch::Handled => {
            reply(
                server,
                connection,
                &copy::skill_tag_handled(locale, &tag_text),
            )
            .await;
            return Ok(());
        }
        SkillDraftMatch::Missing => {
            reply(
                server,
                connection,
                &copy::skill_tag_missing(locale, &tag_text),
            )
            .await;
            return Ok(());
        }
    };
    let draft = reference.draft;
    let title = reference.title;
    let (action, call, confirmation) = if save {
        (
            b"skill-draft-confirm".as_slice(),
            skill_draft_call(true, &draft),
            copy::skill_draft_saved(locale, &title),
        )
    } else {
        (
            b"skill-draft-dismiss".as_slice(),
            skill_draft_call(false, &draft),
            copy::skill_draft_dismissed(locale).to_owned(),
        )
    };
    finish(
        server,
        connection,
        account,
        session,
        inbound,
        action,
        call,
        &confirmation,
        locale,
    )
    .await
}

/// The result of matching one `#S<8hex>` tag against the latest Skill Card.
enum SkillDraftMatch {
    Pending(Box<SkillSaveCardReference>),
    Handled,
    Missing,
}

/// Classifies the latest Card one `#S` tag names: only a pending Card may run
/// a command; a terminal Card reports that it was already handled.
fn skill_draft_match(card: Option<SkillSaveCardReference>) -> SkillDraftMatch {
    match card {
        Some(reference) if reference.state == SkillSaveCardState::Pending => {
            SkillDraftMatch::Pending(Box::new(reference))
        }
        Some(_) => SkillDraftMatch::Handled,
        None => SkillDraftMatch::Missing,
    }
}

/// Builds the command one `#S` reply runs; `title` and `description` stay as
/// the draft recorded them, so a phone reply never rewrites the Card's words.
fn skill_draft_call(save: bool, draft: &str) -> CommandCall {
    if save {
        CommandCall::SkillDraftConfirm(SkillDraftConfirm {
            draft: draft.to_owned(),
            title: None,
            description: None,
        })
    } else {
        CommandCall::SkillDraftDismiss(SkillDraftDismiss {
            draft: draft.to_owned(),
        })
    }
}

/// Declines one Takeover request addressed by `#T<8hex>`.
#[allow(clippy::too_many_arguments)]
async fn decline_tagged_takeover(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    tag: &str,
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    let tag_text = format!("#T{tag}");
    let (matched, known_settled) = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut found = None;
        let mut settled = false;
        for run in state.runs.values() {
            let Some(waiting) = &run.waiting else {
                continue;
            };
            let Some(request) = waiting.request else {
                continue;
            };
            if short_id_hex(request) != tag {
                continue;
            }
            if state.control_request_refusal(run, account.id).is_some() {
                continue;
            }
            if outbound::control_request_wait_pending(waiting) {
                found = Some((run.id, request));
                break;
            } else {
                settled = true;
            }
        }
        (found, settled)
    };
    let Some((run, request)) = matched else {
        let msg = if known_settled {
            copy::control_request_tag_handled(locale, &tag_text)
        } else {
            copy::control_request_tag_missing(locale, &tag_text)
        };
        reply(server, connection, &msg).await;
        return Ok(());
    };
    finish(
        server,
        connection,
        account,
        session,
        inbound,
        b"takeover-decline",
        CommandCall::ControlDecide {
            run,
            request,
            take_control: false,
            handled: None,
        },
        copy::control_request_declined(locale),
        locale,
    )
    .await
}

/// Answers one `#Q<8hex>` tagged reply.
#[allow(clippy::too_many_arguments)]
async fn answer_tagged_question(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    tag: &str,
    answer: &str,
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    let tag_text = format!("#Q{tag}");
    let found = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        tagged_question_match(&state, account.id, tag)
    };
    let (question, options, single_choice) = match found {
        TaggedQuestionMatch::Found {
            question,
            options,
            single_choice,
        } => (question, options, single_choice),
        TaggedQuestionMatch::Handled => {
            reply(
                server,
                connection,
                &copy::question_tag_handled(locale, &tag_text),
            )
            .await;
            return Ok(());
        }
        TaggedQuestionMatch::Missing => {
            reply(
                server,
                connection,
                &copy::question_tag_missing(locale, &tag_text),
            )
            .await;
            return Ok(());
        }
        TaggedQuestionMatch::Conflict => {
            reply(
                server,
                connection,
                &copy::question_tag_conflict(locale, &tag_text),
            )
            .await;
            return Ok(());
        }
    };
    let answer = answer.trim();
    let lower = answer.to_ascii_lowercase();
    let reply_control = if lower == "/skip" || answer == "跳过" {
        ControlText::Skip
    } else if single_choice
        && answer.chars().all(|character| character.is_ascii_digit())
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
        single_choice,
        answer,
        &reply_control,
        locale,
    )
    .await
}

/// The result of matching one deterministic `#Q` tag against current state.
enum TaggedQuestionMatch {
    Found {
        question: Id,
        options: Option<Vec<String>>,
        /// Whether a numeric answer names one of the numbered options.
        single_choice: bool,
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
        // An unauthorised Question tag must look exactly like one that never
        // existed: check the read authority before reporting it as known.
        if state.question_refusal(question, account).is_some() {
            continue;
        }
        if !question.pending() {
            known = true;
            continue;
        }
        // A shared Group/Board Question another member still owns is L2: it
        // never reaches a channel, so its pending tag reads as unknown.
        if !state.question_audience(question, account).direct {
            continue;
        }
        known = true;
        let Some(run) = state.runs.get(&question.run) else {
            continue;
        };
        if run.status != RunStatus::Waiting || run.question != Some(question.question) {
            continue;
        }
        found.push((
            question.question,
            question.input.options.clone(),
            is_single_choice_question(&question.input),
        ));
    }
    match found.len() {
        0 if known => TaggedQuestionMatch::Handled,
        0 => TaggedQuestionMatch::Missing,
        1 => {
            let (question, options, single_choice) = found.pop().expect("one match");
            TaggedQuestionMatch::Found {
                question,
                options,
                single_choice,
            }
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
    locale: ChannelLocale,
) -> Result<bool, ApiError> {
    match pending {
        Pending::Approval { approval } => {
            let Some(kind) = exact_approval_word(text) else {
                return Ok(false);
            };
            decide_approval(
                server, connection, account, session, inbound, approval, kind, locale,
            )
            .await?;
            Ok(true)
        }
        Pending::Question {
            question,
            options,
            single_choice,
        } => {
            answer_question(
                server,
                connection,
                account,
                session,
                inbound,
                question,
                options.as_deref(),
                single_choice,
                text,
                control,
                locale,
            )
            .await?;
            Ok(true)
        }
        Pending::ControlRequest { run, request } => {
            if !declines_control_request(text) {
                return Ok(false);
            }
            let call = CommandCall::ControlDecide {
                run,
                request,
                take_control: false,
                handled: None,
            };
            finish(
                server,
                connection,
                account,
                session,
                inbound,
                b"takeover-decline",
                call,
                copy::control_request_declined(locale),
                locale,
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
                copy::vault_declined(locale),
                locale,
            )
            .await?;
            Ok(true)
        }
    }
}

/// Stops the Chat's active Run, when it has one; a Run that only waits in the
/// queue is cancelled and says so.
async fn stop_run(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    chat: Id,
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    let Some((run, status)) = active_run(server, chat) else {
        reply(server, connection, copy::no_running_task(locale)).await;
        return Ok(());
    };
    let confirmation = if status == RunStatus::Queued {
        copy::queued_request_cancelled(locale)
    } else {
        copy::task_stopped(locale)
    };
    finish(
        server,
        connection,
        account,
        session,
        inbound,
        b"run-stop",
        CommandCall::RunStop { run },
        confirmation,
        locale,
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
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    match execute(server, account, session, inbound, action, call).await {
        Ok(_) => reply(server, connection, confirmation).await,
        Err(error) => {
            reply(
                server,
                connection,
                &copy::action_not_completed(locale, &error),
            )
            .await;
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
    locale: ChannelLocale,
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
            &copy::approval_tag_missing(locale, &tag_text),
        )
        .await;
        return Ok(());
    };
    if !approval_pending(server, approval).await {
        reply(
            server,
            connection,
            &copy::approval_tag_handled(locale, &tag_text),
        )
        .await;
        return Ok(());
    }
    decide_approval(
        server, connection, account, session, inbound, approval, kind, locale,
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
fn approval_waiting(state: &neha_record::state::ReplayState, approval: Id) -> bool {
    state
        .cold()
        .approvals_iter()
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
        .is_some_and(|view| view.lasting_scope.is_some() && view.outgoing_draft.is_none())
}

/// Answers one Approval.
#[allow(clippy::too_many_arguments)]
async fn decide_approval(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    approval: Id,
    kind: TagKind,
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    let (allow, lasting, action, confirmation): (bool, bool, &[u8], &str) = match kind {
        TagKind::Allow => (
            true,
            false,
            b"approval-allow",
            copy::approval_allowed(locale),
        ),
        TagKind::Always => (
            true,
            true,
            b"approval-allow-lasting",
            copy::approval_always_allowed(locale),
        ),
        TagKind::Deny => (
            false,
            false,
            b"approval-deny",
            copy::approval_denied(locale),
        ),
    };
    if lasting && !approval_supports_lasting(server, approval).await {
        reply(
            server,
            connection,
            copy::approval_lasting_unsupported(locale),
        )
        .await;
        return Ok(());
    }
    let call = CommandCall::ApprovalDecide {
        approval,
        allow,
        lasting,
        outgoing_draft: None,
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
        locale,
    )
    .await
}

/// Resolves what one bare reply may settle for this connection.
///
/// Only cards the outbound loop actually delivered to this connection count.
/// A card still inside its four-second window, or one that only exists in a
/// Board or Group, never swallows an ordinary Chat message or approves work
/// the User never saw.
async fn bare_reply(
    server: &SpaceServer,
    connection: &ChannelConnection,
    account: Id,
    target_chat: Id,
) -> BareReply {
    let delivered = server
        .channels
        .delivered_cards_persisted(connection.id)
        .await;
    if delivered.is_empty() {
        return BareReply::None;
    }
    let Ok(approvals) = server.store.reader().pending_approvals(None, false).await else {
        return BareReply::None;
    };
    let Ok(vault_requests) = server
        .store
        .reader()
        .pending_vault_requests(Some(account), None, false)
        .await
    else {
        return BareReply::None;
    };
    let Ok(state) = server.state.read() else {
        return BareReply::None;
    };
    let (reply, live) = delivered_bare_reply(
        &state,
        account,
        target_chat,
        &delivered,
        &approvals,
        &vault_requests,
    );
    server.channels.retain_delivered(connection.id, &live);
    reply
}

/// Decides what one bare reply addresses from the delivered cards that are
/// still live and answerable.
fn delivered_bare_reply(
    state: &State,
    account: Id,
    target_chat: Id,
    delivered: &[DeliveredCard],
    pending_approvals: &[neha_record::state::ApprovalView],
    pending_vault_requests: &[neha_record::state::VaultRequestView],
) -> (BareReply, Vec<DeliveredCard>) {
    let mut live = Vec::new();
    let mut pending = Vec::new();
    for card in delivered {
        match card.kind {
            DeliveredCardKind::Approval => {
                let Some(view) = pending_approvals
                    .iter()
                    .find(|view| view.approval == card.id)
                else {
                    continue;
                };
                if view.decided.is_some() || view.expired {
                    continue;
                }
                if state.is_threaded_container(view.chat)
                    && !state.reads_container(view.chat, account)
                {
                    continue;
                }
                let Some(audience) = state.approval_audience(view, account) else {
                    continue;
                };
                if !audience.can_answer || !audience.direct {
                    continue;
                }
                live.push(*card);
                pending.push((
                    state.container_kind(view.chat),
                    view.chat,
                    Pending::Approval {
                        approval: view.approval,
                    },
                ));
            }
            DeliveredCardKind::Question => {
                let Some(view) = state.questions.get(&card.id) else {
                    continue;
                };
                if !view.pending() {
                    continue;
                }
                if state.is_threaded_container(view.chat)
                    && !state.reads_container(view.chat, account)
                {
                    continue;
                }
                let Some(run) = state.runs.get(&view.run) else {
                    continue;
                };
                if run.status != RunStatus::Waiting || run.question != Some(view.question) {
                    continue;
                }
                if !state.question_audience(view, account).direct {
                    continue;
                }
                live.push(*card);
                pending.push((
                    state.container_kind(view.chat),
                    view.chat,
                    Pending::Question {
                        question: view.question,
                        options: view.input.options.clone(),
                        single_choice: is_single_choice_question(&view.input),
                    },
                ));
            }
            DeliveredCardKind::Vault => {
                let Some(view) = pending_vault_requests
                    .iter()
                    .find(|view| view.request == card.id)
                else {
                    continue;
                };
                if !view.pending() || view.acting != account {
                    continue;
                }
                if state.runs.get(&view.run).and_then(|run| run.active_wait())
                    != Some(ActiveWait::VaultRequest(view.request))
                {
                    continue;
                }
                if state.credential_refusal(view, account).is_some() {
                    continue;
                }
                live.push(*card);
                pending.push((
                    state.container_kind(view.chat),
                    view.chat,
                    Pending::Vault {
                        request: view.request,
                    },
                ));
            }
            DeliveredCardKind::ControlRequest => {
                let Some(view) = state.runs.values().find(|view| {
                    view.waiting.as_ref().is_some_and(|waiting| {
                        outbound::control_request_wait_pending(waiting)
                            && waiting.request == Some(card.id)
                    })
                }) else {
                    continue;
                };
                if view.quiet || view.subagent.is_some() {
                    continue;
                }
                if state.control_request_refusal(view, account).is_some() {
                    continue;
                }
                let Some(request) = view.waiting.as_ref().and_then(|waiting| waiting.request)
                else {
                    continue;
                };
                live.push(*card);
                pending.push((
                    state.container_kind(view.chat),
                    view.chat,
                    Pending::ControlRequest {
                        run: view.id,
                        request,
                    },
                ));
            }
        }
    }
    if pending.is_empty() {
        return (BareReply::None, live);
    }
    if pending.len() > 1 {
        return (BareReply::Ambiguous, live);
    }
    let (container, chat, item) = pending.pop().expect("one pending");
    let reply = if container == Some(ContainerKind::Chat) && chat == target_chat {
        BareReply::TargetChat(item)
    } else if matches!(container, Some(ContainerKind::Board | ContainerKind::Group))
        && matches!(item, Pending::Approval { .. } | Pending::Question { .. })
    {
        // When the target 1:1 Chat has nothing pending and exactly one
        // delivered Board/Group card is waiting across the Space, a bare reply
        // settles it directly (aligned with docs/channels.md). Another Bot's
        // private Chat never takes a bare reply.
        BareReply::SharedContainer(item)
    } else {
        BareReply::CrossContainer
    };
    (reply, live)
}

/// Answers every pending Approval in this Chat with Allow once.
#[allow(clippy::too_many_arguments)]
async fn allow_all(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    chat: Id,
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    let mut waiting = server
        .store
        .reader()
        .pending_approvals(Some(chat), false)
        .await
        .map_err(crate::commands::store_error)?;
    let drafts = waiting
        .iter()
        .filter(|view| {
            view.chat == chat
                && view.decided.is_none()
                && !view.expired
                && view.outgoing_draft.is_some()
        })
        .count();
    waiting.retain(|view| {
        view.chat == chat
            && view.decided.is_none()
            && !view.expired
            && view.outgoing_draft.is_none()
    });
    waiting.sort_by_key(|view| view.seq);
    let approvals: Vec<Id> = waiting.into_iter().map(|view| view.approval).collect();
    if approvals.is_empty() {
        if drafts > 0 {
            reply(server, connection, copy::allow_all_drafts_only(locale)).await;
        } else {
            reply(server, connection, copy::allow_all_none(locale)).await;
        }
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
            outgoing_draft: None,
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
    let text = copy::allow_all_result(locale, allowed, failed, drafts);
    reply(server, connection, &text).await;
    Ok(())
}

/// Returns every Approval this Chat still waits on, oldest first.
#[cfg(test)]
fn pending_approvals(state: &neha_record::state::ReplayState, chat: Id) -> Vec<Id> {
    let mut waiting = state
        .cold()
        .approvals_iter()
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
fn declines_control_request(text: &str) -> bool {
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

/// Returns whether `input` is a single-choice Question with numbered options:
/// only that mode maps a bare number or a numbered inline button to an option
/// index.
fn is_single_choice_question(input: &QuestionInput) -> bool {
    input.options.is_some() && input.multi != Some(true) && input.fields.is_none()
}

/// Returns the option text one numbered Telegram button selects, when the
/// Question is single-choice; a multiple-choice Question or a light form
/// answers by plain text instead.
fn single_choice_option(input: &QuestionInput, index: usize) -> Option<&str> {
    if !is_single_choice_question(input) {
        return None;
    }
    input.options.as_ref()?.get(index).map(String::as_str)
}

/// Builds the decision one inbound reply records.
///
/// A single-choice Question maps a valid option number to its option; every
/// other reply (including every reply to a multiple-choice Question or a
/// light form) is kept as the User's own text.
fn question_decision(
    options: Option<&[String]>,
    single_choice: bool,
    text: &str,
    control: &ControlText,
) -> QuestionAnswer {
    match control {
        ControlText::Skip => QuestionAnswer::Skipped,
        ControlText::Number(number)
            if single_choice
                && *number >= 1
                && options.is_some_and(|options| (*number as usize) <= options.len()) =>
        {
            let index = *number as usize - 1;
            let chosen = options
                .and_then(|options| options.get(index))
                .cloned()
                .unwrap_or_default();
            QuestionAnswer::Answered {
                text: chosen,
                option: Some(index),
                options: None,
                answers: None,
            }
        }
        _ => QuestionAnswer::Answered {
            text: text.to_owned(),
            option: None,
            options: None,
            answers: None,
        },
    }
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
    single_choice: bool,
    text: &str,
    control: &ControlText,
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    let decision = question_decision(options, single_choice, text, control);
    let (action, confirmation): (&[u8], &str) = match &decision {
        QuestionAnswer::Skipped => (b"question-skip", copy::question_skipped(locale)),
        QuestionAnswer::Answered {
            option: Some(_), ..
        } => (b"question-answer", copy::question_choice_submitted(locale)),
        QuestionAnswer::Answered { .. } => {
            (b"question-answer", copy::question_answer_submitted(locale))
        }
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
        locale,
    )
    .await
}

/// Returns the Chat's active Run and its recorded status, when one works,
/// waits, or queues.
fn active_run(server: &SpaceServer, chat: Id) -> Option<(Id, RunStatus)> {
    let state = server.state.read().ok()?;
    if let Some(run) = state.chats.get(&chat).and_then(|chat| chat.active_run)
        && let Some(view) = state.runs.get(&run)
        && view.status.is_active()
    {
        return Some((run, view.status));
    }
    state
        .runs
        .values()
        .filter(|run| {
            run.chat == chat
                && !run.quiet
                && run.subagent.is_none()
                && matches!(
                    run.status,
                    RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                )
        })
        .min_by_key(|run| run.seq)
        .map(|run| (run.id, run.status))
}

/// Builds the `/status` answer from live state.
async fn status_summary(
    server: &SpaceServer,
    connection: &ChannelConnection,
    account: Id,
    chat: Id,
    bot: Id,
    locale: ChannelLocale,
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
            .unwrap_or_else(|| match locale {
                ChannelLocale::Zh => "未知 Bot".to_owned(),
                ChannelLocale::En => "Unknown Bot".to_owned(),
            });
        let chat_status = state
            .chats
            .get(&chat)
            .map(|view| view.status)
            .unwrap_or_default();
        let queued = state
            .runs
            .values()
            .filter(|run| {
                run.chat == chat
                    && run.bot == bot
                    && run.subagent.is_none()
                    && run.status == RunStatus::Queued
            })
            .count();
        let lane_busy = state.runs.values().any(|run| {
            run.chat == chat
                && run.bot == bot
                && run.subagent.is_none()
                && matches!(run.status, RunStatus::Running | RunStatus::Waiting)
        });
        let effective_limit = neha_bot::concurrency::effective_limits(
            &state,
            &server.config.limits,
            &server.config.ceilings,
        )
        .max_concurrent_runs_per_bot;
        let busy_elsewhere = queued > 0
            && !lane_busy
            && server.runs.executing_main_count(bot, None) >= effective_limit as usize;
        let mut approvals: Vec<(neha::seq::Seq, Id, String)> = all_pending_approvals
            .iter()
            .filter(|view| view.chat == chat && view.decided.is_none() && !view.expired)
            .filter_map(|view| {
                let audience = state.approval_audience(view, account)?;
                (audience.can_answer && audience.direct)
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
                view.chat == chat && view.pending() && state.question_audience(view, account).direct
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
                        .is_some_and(outbound::control_request_wait_pending)
            })
            .map(|view| {
                (
                    view.id,
                    view.waiting.as_ref().and_then(|waiting| waiting.request),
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
            .map(|view| (view.request, short(&view.label, 60)))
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
            if !audience.can_answer || !audience.direct {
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
            if !state.question_audience(view, account).direct {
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
            queued,
            busy_elsewhere,
            approvals,
            questions,
            takeovers,
            vaults,
            other_approvals,
            other_questions,
        }
    };
    let mut lines = Vec::new();
    match locale {
        ChannelLocale::Zh => {
            lines.push(format!("目标 Bot：{}", attention.bot_name));
            lines.push(format!(
                "聊天状态：{}",
                copy::chat_status_label(locale, attention.chat_status)
            ));
        }
        ChannelLocale::En => {
            lines.push(format!("Target Bot: {}", attention.bot_name));
            lines.push(format!(
                "Chat status: {}",
                copy::chat_status_label(locale, attention.chat_status)
            ));
        }
    }
    lines.push(copy::queued_status_line(
        locale,
        attention.queued,
        attention.busy_elsewhere,
        &attention.bot_name,
    ));
    if attention.approvals.is_empty() {
        lines.push(match locale {
            ChannelLocale::Zh => "待批操作：无".to_owned(),
            ChannelLocale::En => "Pending approvals: none".to_owned(),
        });
    } else {
        lines.push(match locale {
            ChannelLocale::Zh => format!("待批操作：{} 个", attention.approvals.len()),
            ChannelLocale::En => format!("Pending approvals: {}", attention.approvals.len()),
        });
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
        lines.push(match locale {
            ChannelLocale::Zh => "待回答提问：无".to_owned(),
            ChannelLocale::En => "Pending questions: none".to_owned(),
        });
    } else {
        lines.push(match locale {
            ChannelLocale::Zh => format!("待回答提问：{} 个", attention.questions.len()),
            ChannelLocale::En => format!("Pending questions: {}", attention.questions.len()),
        });
        for (index, (question, text)) in attention.questions.iter().enumerate() {
            let tag = crate::channel::batch::question_tag(*question);
            lines.push(format!("{}. {tag} {text}", index + 1));
        }
    }
    if !attention.takeovers.is_empty() {
        lines.push(match locale {
            ChannelLocale::Zh => format!("等待你控制屏幕：{} 个", attention.takeovers.len()),
            ChannelLocale::En => format!("Pending control requests: {}", attention.takeovers.len()),
        });
        for (run, request, text) in &attention.takeovers {
            let tag_prefix = request
                .map(control_request_tag)
                .unwrap_or_else(|| run.to_string());
            match text {
                Some(text) if !text.is_empty() => lines.push(format!("{tag_prefix} {text}")),
                _ => lines.push(tag_prefix),
            }
        }
    }
    if !attention.vaults.is_empty() {
        lines.push(match locale {
            ChannelLocale::Zh => format!("待填写凭证：{} 个", attention.vaults.len()),
            ChannelLocale::En => format!("Pending credentials: {}", attention.vaults.len()),
        });
        for (request, label) in &attention.vaults {
            let tag = vault_tag(*request);
            lines.push(format!("{tag} {label}"));
        }
    }
    let other_total = attention.other_approvals.len() + attention.other_questions.len();
    if other_total > 0 {
        lines.push(match locale {
            ChannelLocale::Zh => format!("其它待处理：{other_total} 个"),
            ChannelLocale::En => format!("Other pending items: {other_total}"),
        });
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

/// Downloads the inbound Files, records them, and sends them in a single
/// `MessageSend` carrying up to `MAX_MESSAGE_FILES` attachments.
#[allow(clippy::too_many_arguments)]
async fn send_message(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    account: &Account,
    session: &Session,
    inbound: &ChannelInbound,
    chat: Id,
    text: &str,
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    let mut files = Vec::new();
    if !inbound.files.is_empty() {
        let context = server.command_context();
        if let Err(error) = crate::commands::admit_write_gate(&context, account.id, true).await {
            reply(
                server,
                connection,
                &copy::file_receive_failed(locale, Some(&error)),
            )
            .await;
            return Ok(());
        }
        files = download_files(server, connection, account, inbound, chat, locale).await;
    }
    let mut body = text.to_owned();
    if let Some(quoted) = inbound
        .quoted_text
        .as_deref()
        .map(str::trim)
        .filter(|quoted| !quoted.is_empty())
    {
        body = copy::quote_prefix(locale, quoted, &body);
    }
    if files.is_empty() && body.trim().is_empty() {
        return Ok(());
    }
    send_one(
        server, connection, account, session, inbound, chat, body, files, b"send", locale,
    )
    .await?;
    if inbound
        .text
        .as_deref()
        .unwrap_or_default()
        .trim()
        .is_empty()
        && let Some(voice) = inbound.files.iter().find(|file| file.kind == "voice")
    {
        let echo = copy::voice_saved_echo(locale, connection.kind, voice.duration_secs);
        reply(server, connection, &echo).await;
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
    locale: ChannelLocale,
) -> Vec<Id> {
    let mut files = Vec::new();
    for (index, file) in inbound.files.iter().take(MAX_FILES).enumerate() {
        let kind = media_kind(&file.kind);
        let downloaded = match connection.kind {
            ChannelKind::Weixin => {
                let Ok(client) = server.channels.client(connection) else {
                    reply(server, connection, &copy::file_receive_failed(locale, None)).await;
                    return files;
                };
                let media = InboundMedia {
                    kind,
                    name: file.name.clone(),
                    url: file.url.clone(),
                    aes_key: file.key,
                    encrypted_size: None,
                    plain_size: file.size,
                    duration_secs: file.duration_secs,
                };
                client.download(&media).await
            }
            ChannelKind::Telegram => {
                let Ok(client) = server.channels.telegram_client(connection) else {
                    reply(server, connection, &copy::file_receive_failed(locale, None)).await;
                    return files;
                };
                let Some(file_id) = parse_file_url(&file.url) else {
                    reply(server, connection, &copy::file_receive_failed(locale, None)).await;
                    continue;
                };
                client
                    .download_file(file_id, kind, file.name.clone(), file.size)
                    .await
            }
        };
        let downloaded = match downloaded {
            Ok(downloaded) => downloaded,
            Err(error) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.download_failed",
                    connection = %connection.id,
                    error = %error,
                    "an inbound File could not be downloaded"
                );
                reply(server, connection, &copy::file_receive_failed(locale, None)).await;
                continue;
            }
        };
        let name = file
            .name
            .clone()
            .or(downloaded.name.clone())
            .unwrap_or_else(|| default_file_name(&file.kind, connection.kind, index + 1));
        let upload = FileUpload {
            name,
            media_type: downloaded.media_type.clone(),
            bytes: downloaded.bytes.into(),
        };
        let prepared = match crate::commands::prepare_file(
            &server.command_context().chats_env(),
            account.id,
            chat,
            upload,
        )
        .await
        {
            Ok(prepared) => prepared,
            Err(error) => {
                reply(server, connection, &copy::file_save_failed(locale, &error)).await;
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
                reply(server, connection, &copy::file_save_failed(locale, &error)).await;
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
    files: Vec<Id>,
    action: &[u8],
    locale: ChannelLocale,
) -> Result<(), ApiError> {
    let first = files.first().copied();
    let call = CommandCall::MessageSend(MessageSend {
        chat,
        text,
        files,
        file: first,
        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
        locale: Some(locale.bcp47().to_owned()),
    });
    match execute(server, account, session, inbound, action, call).await {
        Ok(outcome) => {
            tracing::debug!(
                target: "neha::channel",
                event = "channel.inbound.sent",
                connection = %connection.id,
                message = %inbound.message_id,
                "a channel message was recorded"
            );
            // A retried inbound message replays the recorded outcome with no
            // events; only the first execution may schedule its queue notice.
            if !outcome.events.is_empty()
                && let Ok(result) =
                    serde_json::from_value::<MessageSendResult>(outcome.result.clone())
            {
                for target in result.targets {
                    if let DispatchTarget::Queued { bot, run, .. } = target {
                        spawn_queued_notice(server, connection.id, locale, bot, run);
                    }
                }
            }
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
            reply(
                server,
                connection,
                &copy::message_send_failed(locale, &error),
            )
            .await;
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

/// How long a channel message must remain queued before its one light notice.
const QUEUED_NOTICE_DELAY_US: i64 = 5_000_000;

/// Waits five seconds on the Space's clock and sends one short notice only if
/// the Run is still queued then; a Run that started, finished, or was cancelled
/// inside the window stays completely silent. The wait ends on Space shutdown.
fn spawn_queued_notice(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    locale: ChannelLocale,
    bot: Id,
    run: Id,
) {
    if server.is_closed() {
        return;
    }
    let mut stop_changes = server.runs.stop_changes();
    if *stop_changes.borrow() {
        return;
    }
    let clock = server.expiry.clock();
    let deadline = clock
        .now()
        .as_microseconds()
        .checked_add(QUEUED_NOTICE_DELAY_US)
        .and_then(neha::time::Timestamp::from_microseconds);
    let Some(deadline) = deadline else {
        return;
    };
    let server = Arc::clone(server);
    let mut stopping = server.subscribe_stopping();
    tokio::spawn(async move {
        let wait = clock.sleep_until(deadline);
        tokio::pin!(wait);
        tokio::select! {
            _ = &mut wait => {}
            _ = stopping.recv() => return,
            _ = stop_changes.changed() => return,
        }
        if server.is_closed() || *stop_changes.borrow() {
            return;
        }
        let Some(connection) = server
            .channels
            .connection(connection_id)
            .filter(|connection| connection.status == ChannelStatus::Active)
        else {
            return;
        };
        let Some((bot_name, position, busy_elsewhere, chat)) = ({
            let Ok(state) = server.state.read() else {
                return;
            };
            let Some(view) = state.runs.get(&run) else {
                return;
            };
            if view.status != RunStatus::Queued {
                return;
            }
            let bot_name = state
                .bots
                .get(&bot)
                .map(|view| view.name.clone())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| "Bot".to_owned());
            let earlier = if view.subagent.is_none() {
                state
                    .runs
                    .values()
                    .filter(|other| {
                        other.id != view.id
                            && other.bot == view.bot
                            && other.chat == view.chat
                            && other.thread_id == view.thread_id
                            && other.subagent.is_none()
                            && matches!(other.status, RunStatus::Queued | RunStatus::Running)
                            && other.seq < view.seq
                    })
                    .count()
            } else {
                0
            };
            let position = u32::try_from(earlier.saturating_add(1)).unwrap_or(u32::MAX);
            let effective_limit = neha_bot::concurrency::effective_limits(
                &state,
                &server.config.limits,
                &server.config.ceilings,
            )
            .max_concurrent_runs_per_bot;
            let busy_elsewhere = position == 1
                && view.subagent.is_none()
                && server.runs.executing_main_count(view.bot, Some(run))
                    >= effective_limit as usize;
            Some((bot_name, position, busy_elsewhere, view.chat))
        }) else {
            return;
        };
        let can_stop_cancel = active_run(&server, chat).is_some_and(|(id, _)| id == run);
        let notice =
            copy::queued_light_notice(locale, busy_elsewhere, position, &bot_name, can_stop_cancel);
        reply(&server, &connection, &notice).await;
    });
}

/// Records every Run a channel Message started as channel-originated.
async fn record_origins(
    server: &SpaceServer,
    connection: Id,
    outcome: &Outcome,
) -> Result<(), neha_record_sql::store::StoreError> {
    let Ok(result) = serde_json::from_value::<MessageSendResult>(outcome.result.clone()) else {
        return Ok(());
    };
    for target in &result.targets {
        server
            .store
            .channels()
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
fn default_file_name(kind: &str, channel_kind: ChannelKind, index: usize) -> String {
    let extension = match (kind, channel_kind) {
        ("image", _) => "jpg",
        ("voice", ChannelKind::Telegram) => "ogg",
        ("voice", ChannelKind::Weixin) => "silk",
        ("video", _) => "mp4",
        _ => "bin",
    };
    format!("{kind}-{index}.{extension}")
}

#[cfg(test)]
mod tests {
    use neha_record::state::{ApprovalView, ColdAccess as _, ColdSnapshot, ReplayState};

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
            callback: None,
            language_code: None,
        }
    }

    fn attached_file() -> crate::channel::InboundFile {
        crate::channel::InboundFile {
            kind: "image".to_owned(),
            name: None,
            url: "https://cdn.example/1".to_owned(),
            key: None,
            size: None,
            duration_secs: None,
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
        assert!(declines_control_request("0"));
        assert!(declines_control_request("暂不"));
        assert!(declines_control_request("SKIP"));
        assert!(!declines_control_request("不接管"));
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
            mcp_url_plan: None,
            cautions: Vec::new(),
            decided: decided.then_some(true),
            expires_at: None,
            review_reason: None,
            review_context: None,
            review_unavailable: false,
            review_failed: false,
            http_fill_origin: None,
            app: None,
            outgoing_draft: None,
            decided_outgoing_draft: None,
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
        let mut state = ReplayState::default();
        // The second old card is decided or expired and must not be answered.
        state
            .cold_mut()
            .push_approval(approval_view(chat, first, 2, false, false));
        state
            .cold_mut()
            .push_approval(approval_view(chat, second, 1, false, false));
        state
            .cold_mut()
            .push_approval(approval_view(chat, Id::new(), 3, true, false));
        state
            .cold_mut()
            .push_approval(approval_view(chat, Id::new(), 4, false, true));
        state
            .cold_mut()
            .push_approval(approval_view(other_chat, Id::new(), 5, false, false));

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

    #[test]
    fn skill_draft_tags_parse_save_and_dismiss_without_stealing_other_controls() {
        assert_eq!(
            classify_text("1 #S1a2b3c4d"),
            ControlText::TaggedSkillDraft {
                save: true,
                tag: "1a2b3c4d".to_owned(),
            }
        );
        assert_eq!(
            classify_text("0 #S1a2b3c4d"),
            ControlText::TaggedSkillDraft {
                save: false,
                tag: "1a2b3c4d".to_owned(),
            }
        );
        assert_eq!(
            classify_text("#s1A2B3C4D 1"),
            ControlText::TaggedSkillDraft {
                save: true,
                tag: "1a2b3c4d".to_owned(),
            }
        );
        assert_eq!(
            classify_text("取消 #S1a2b3c4d"),
            ControlText::TaggedSkillDraft {
                save: false,
                tag: "1a2b3c4d".to_owned(),
            }
        );
        assert_eq!(
            classify_text("保存 #S1a2b3c4d"),
            ControlText::TaggedSkillDraft {
                save: true,
                tag: "1a2b3c4d".to_owned(),
            }
        );
        // A short, malformed, or tagless reply stays ordinary text.
        assert_eq!(classify_text("#S1a2b3c4d"), ControlText::Text);
        assert_eq!(classify_text("1 #S1a2b"), ControlText::Text);
        assert_eq!(classify_text("1 #S1a2b3c4g"), ControlText::Text);
        assert_eq!(classify_text("2 #S1a2b3c4d"), ControlText::Text);
        assert_eq!(classify_text("1 #S1a2b3c4d 0"), ControlText::Text);
        // The existing tag families keep their own meanings.
        assert_eq!(
            classify_text("1 #A3"),
            ControlText::Tagged {
                kind: TagKind::Allow,
                tag: 3,
            }
        );
        assert_eq!(
            classify_text("1 #Q1a2b3c4d"),
            ControlText::TaggedQuestion {
                tag: "1a2b3c4d".to_owned(),
                answer: "1".to_owned(),
            }
        );
        assert_eq!(
            classify_text("0 #V1a2b3c4d"),
            ControlText::TaggedVaultDecline {
                tag: "1a2b3c4d".to_owned(),
            }
        );
        assert_eq!(
            classify_text("0 #T1a2b3c4d"),
            ControlText::TaggedControlRequestDecline {
                tag: "1a2b3c4d".to_owned(),
            }
        );
    }

    fn skill_save_reference(state: SkillSaveCardState) -> SkillSaveCardReference {
        use neha::record::{SkillLibrary, SkillSaveReason};

        SkillSaveCardReference {
            state,
            draft: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            name: "sort-raw-photos".to_owned(),
            title: "Sort RAW photos".to_owned(),
            description: "Sort a camera folder by date.".to_owned(),
            summary_steps: vec!["Read the folder".to_owned()],
            scope: SkillLibrary::Bot,
            script_names: Vec::new(),
            reasons: vec![SkillSaveReason::Space],
            skill: None,
            updated: false,
            snapshot: None,
        }
    }

    #[test]
    fn a_skill_tag_runs_confirm_or_dismiss_only_for_a_pending_latest_card() {
        let pending = skill_save_reference(SkillSaveCardState::Pending);
        let draft = pending.draft.clone();
        assert!(matches!(
            skill_draft_match(Some(pending)),
            SkillDraftMatch::Pending(reference) if reference.draft == draft
        ));
        for state in [
            SkillSaveCardState::Saved,
            SkillSaveCardState::Replaced,
            SkillSaveCardState::Dismissed,
            SkillSaveCardState::Undone,
        ] {
            assert!(
                matches!(
                    skill_draft_match(Some(skill_save_reference(state))),
                    SkillDraftMatch::Handled
                ),
                "{state:?} must not be answered again"
            );
        }
        assert!(matches!(skill_draft_match(None), SkillDraftMatch::Missing));

        let draft = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(
            skill_draft_call(true, draft),
            CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                draft: draft.to_owned(),
                title: None,
                description: None,
            })
        );
        assert_eq!(
            skill_draft_call(false, draft),
            CommandCall::SkillDraftDismiss(SkillDraftDismiss {
                draft: draft.to_owned(),
            })
        );
    }

    fn chat_question_state() -> (ReplayState, Id, Id, Id, Id, Id, Id) {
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
                neha_record::state::UserView {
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
            neha_record::state::QuestionView {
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
                    multi: None,
                    fields: None,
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
        (
            ReplayState::from_snapshot(state, ColdSnapshot::default()),
            owner,
            other,
            bot.id,
            chat,
            run,
            question,
        )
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
                single_choice,
            } => {
                assert_eq!(found, question);
                assert_eq!(options, Some(vec!["EU".to_owned(), "US".to_owned()]));
                assert!(single_choice);
            }
            _ => panic!("the owner should match the pending Question"),
        }
        // Another User's tag lookup must look exactly like a tag that never
        // existed: no Handled/Missing oracle for a private Question.
        assert!(matches!(
            tagged_question_match(&state, other, &tag),
            TaggedQuestionMatch::Missing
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
    fn multiple_choice_and_form_questions_answer_by_free_text() {
        use neha::record::{QuestionField, QuestionFieldKind};

        let options = vec!["EU".to_owned(), "US".to_owned()];
        let single = QuestionInput {
            text: "Which region?".to_owned(),
            options: Some(options.clone()),
            multi: None,
            fields: None,
            detail: None,
        };
        let multi = QuestionInput {
            multi: Some(true),
            ..single.clone()
        };
        let form = QuestionInput {
            text: "Plan the trip".to_owned(),
            options: None,
            multi: None,
            fields: Some(vec![QuestionField {
                id: "destination".to_owned(),
                label: "Destination".to_owned(),
                kind: QuestionFieldKind::Choice {
                    options: options.clone(),
                },
            }]),
            detail: None,
        };

        assert!(is_single_choice_question(&single));
        assert!(!is_single_choice_question(&multi));
        assert!(!is_single_choice_question(&form));
        assert_eq!(single_choice_option(&single, 1), Some("US"));
        assert_eq!(single_choice_option(&single, 2), None);
        assert_eq!(single_choice_option(&multi, 0), None);
        assert_eq!(single_choice_option(&form, 0), None);

        // A single-choice number still names its offered option.
        assert_eq!(
            question_decision(Some(options.as_slice()), true, "2", &ControlText::Number(2)),
            QuestionAnswer::Answered {
                text: "US".to_owned(),
                option: Some(1),
                options: None,
                answers: None,
            }
        );
        // An out-of-range number stays the User's text, never an option.
        assert_eq!(
            question_decision(Some(options.as_slice()), true, "7", &ControlText::Number(7)),
            QuestionAnswer::Answered {
                text: "7".to_owned(),
                option: None,
                options: None,
                answers: None,
            }
        );
        // A multiple-choice Question keeps one natural-language reply as text.
        assert_eq!(
            question_decision(
                Some(options.as_slice()),
                false,
                "1",
                &ControlText::Number(1)
            ),
            QuestionAnswer::Answered {
                text: "1".to_owned(),
                option: None,
                options: None,
                answers: None,
            }
        );
        assert_eq!(
            question_decision(
                Some(options.as_slice()),
                false,
                "EU and US",
                &ControlText::Text
            ),
            QuestionAnswer::Answered {
                text: "EU and US".to_owned(),
                option: None,
                options: None,
                answers: None,
            }
        );
        // A light form answers with the User's own words too.
        assert_eq!(
            question_decision(None, false, "杭州，两个人", &ControlText::Text),
            QuestionAnswer::Answered {
                text: "杭州，两个人".to_owned(),
                option: None,
                options: None,
                answers: None,
            }
        );
        // Skip stays a skip in every mode.
        assert_eq!(
            question_decision(None, false, "/skip", &ControlText::Skip),
            QuestionAnswer::Skipped
        );
        assert_eq!(
            question_decision(Some(options.as_slice()), true, "/skip", &ControlText::Skip),
            QuestionAnswer::Skipped
        );
    }

    #[test]
    fn tagged_approvals_resolve_across_chats_and_never_leak_into_allow_all() {
        let chat = Id::new();
        let board = Id::new();
        let board_approval = Id::new();
        let mut state = ReplayState::default();
        state
            .cold_mut()
            .push_approval(approval_view(chat, Id::new(), 1, false, false));
        state
            .cold_mut()
            .push_approval(approval_view(board, board_approval, 2, false, false));
        // A persisted connection tag resolves to the Board Approval regardless
        // of the Chat it came from; `全部允许` stays scoped to this Chat.
        assert!(approval_waiting(&state, board_approval));
        assert!(!pending_approvals(&state, chat).contains(&board_approval));
        assert_eq!(pending_approvals(&state, board), vec![board_approval]);
    }

    /// A shared standalone Board with a waiting Question and its Bot member.
    fn add_board_question(state: &mut State, owner: Id, bot: Id, text: &str) -> (Id, Id, Id) {
        use neha_record::state::{BoardView, QuestionView};
        let board = Id::new();
        let run = Id::new();
        let question = Id::new();
        state.boards.insert(
            board,
            serde_json::from_value::<BoardView>(serde_json::json!({
                "board": board,
                "owner": owner,
                "name": "Shared Board",
                "description": "shared",
                "standalone": true,
                "claimants": [bot],
                "tags": [],
                "created": neha::time::Timestamp::UNIX_EPOCH,
                "members": [{
                    "member": {"kind": "bot", "id": bot},
                    "role": "post",
                }],
            }))
            .expect("a Board view"),
        );
        let mut run_view = crate::commands::fixtures::run_view(None);
        run_view.id = run;
        run_view.chat = board;
        run_view.bot = bot;
        run_view.acting = owner;
        run_view.status = RunStatus::Waiting;
        run_view.question = Some(question);
        state.runs.insert(run, run_view);
        state.questions.insert(
            question,
            QuestionView {
                question,
                message: Id::new(),
                run,
                chat: board,
                bot,
                acting: owner,
                step: 1,
                index: 0,
                call: "call-board-q".to_owned(),
                input: neha::record::QuestionInput {
                    text: text.to_owned(),
                    options: None,
                    multi: None,
                    fields: None,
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
        (board, run, question)
    }

    /// A shared standalone Board with a waiting Approval and its Bot member.
    fn add_board_approval(state: &mut ReplayState, owner: Id, bot: Id) -> (Id, Id, ApprovalView) {
        use neha_record::state::BoardView;
        let board = Id::new();
        let run = Id::new();
        let approval = Id::new();
        state.boards.insert(
            board,
            serde_json::from_value::<BoardView>(serde_json::json!({
                "board": board,
                "owner": owner,
                "name": "Shared Board",
                "standalone": true,
                "claimants": [bot],
                "tags": [],
                "created": neha::time::Timestamp::UNIX_EPOCH,
                "members": [{
                    "member": {"kind": "bot", "id": bot},
                    "role": "post",
                }],
            }))
            .expect("a Board view"),
        );
        let mut view = approval_view(board, approval, 4, false, false);
        view.run = run;
        view.bot = bot;
        view.acting = owner;
        let mut run_view = crate::commands::fixtures::run_view(None);
        run_view.id = run;
        run_view.chat = board;
        run_view.bot = bot;
        run_view.acting = owner;
        run_view.status = RunStatus::Waiting;
        run_view.approval = Some(approval);
        state.runs.insert(run, run_view);
        let stored = view.clone();
        state.cold_mut().push_approval(view);
        (board, run, stored)
    }

    /// One target Chat with its own waiting Approval.
    fn add_chat_approval(
        state: &mut ReplayState,
        owner: Id,
        bot: Id,
        chat: Id,
    ) -> (Id, ApprovalView) {
        let approval = Id::new();
        let run = Id::new();
        let mut view = approval_view(chat, approval, 5, false, false);
        view.run = run;
        view.bot = bot;
        view.acting = owner;
        let mut run_view = crate::commands::fixtures::run_view(None);
        run_view.id = run;
        run_view.chat = chat;
        run_view.bot = bot;
        run_view.acting = owner;
        run_view.status = RunStatus::Waiting;
        run_view.approval = Some(approval);
        state.runs.insert(run, run_view);
        let stored = view.clone();
        state.cold_mut().push_approval(view);
        (run, stored)
    }

    fn card(kind: DeliveredCardKind, id: Id) -> DeliveredCard {
        DeliveredCard { kind, id }
    }

    fn settles_bare(reply: &BareReply) -> bool {
        matches!(
            reply,
            BareReply::TargetChat(_) | BareReply::SharedContainer(_)
        )
    }

    #[test]
    fn a_sole_delivered_shared_question_settles_bare_when_target_chat_is_clear() {
        let (mut state, owner, _other, bot, chat, _run, chat_question) = chat_question_state();
        state.questions.remove(&chat_question);
        if let Some(run) = state.runs.values_mut().next() {
            run.status = RunStatus::Succeeded;
            run.question = None;
        }
        let (_board, _board_run, board_question) =
            add_board_question(&mut state, owner, bot, "Board only?");
        let approvals: Vec<ApprovalView> = state.cold().approvals_iter().cloned().collect();
        let vaults: Vec<neha_record::state::VaultRequestView> = Vec::new();

        // Undelivered shared Question: a bare private message is not settled.
        let (reply, _) = delivered_bare_reply(&state, owner, chat, &[], &approvals, &vaults);
        assert!(matches!(reply, BareReply::None));
        assert!(!settles_bare(&reply));

        // Delivered sole shared Question while target Chat is clear: settles
        // directly, aligned with docs/channels.md.
        let shared = [card(DeliveredCardKind::Question, board_question)];
        let (reply, live) = delivered_bare_reply(&state, owner, chat, &shared, &approvals, &vaults);
        assert!(
            matches!(reply, BareReply::SharedContainer(Pending::Question { question, .. }) if question == board_question),
            "sole delivered Board Question should settle bare when Chat has nothing pending: {reply:?}"
        );
        assert!(settles_bare(&reply));
        assert_eq!(live, shared, "the live delivered card stays tracked");
    }

    #[test]
    fn an_unseen_approval_is_never_approved_by_a_bare_yes() {
        let (mut state, owner, _other, bot, chat, _run, _question) = chat_question_state();
        state.questions.clear();
        for run in state.runs.values_mut() {
            run.status = RunStatus::Succeeded;
            run.question = None;
        }
        let (_board, _board_run, approval) = add_board_approval(&mut state, owner, bot);
        let approvals: Vec<ApprovalView> = state.cold().approvals_iter().cloned().collect();
        let vaults: Vec<neha_record::state::VaultRequestView> = Vec::new();

        let (reply, _) = delivered_bare_reply(&state, owner, chat, &[], &approvals, &vaults);
        assert!(
            matches!(reply, BareReply::None),
            "an unseen Board Approval is never a bare target: {reply:?}"
        );
        let delivered = [card(DeliveredCardKind::Approval, approval.approval)];
        let (reply, _) = delivered_bare_reply(&state, owner, chat, &delivered, &approvals, &vaults);
        assert!(
            matches!(reply, BareReply::SharedContainer(Pending::Approval { approval: id }) if id == approval.approval),
            "sole delivered Board Approval settles bare when Chat is clear: {reply:?}"
        );
        assert!(settles_bare(&reply));
    }

    #[test]
    fn vault_and_control_request_tags_and_telegram_callbacks_parse() {
        assert_eq!(
            classify_text("0 #V1a2b3c4d"),
            ControlText::TaggedVaultDecline {
                tag: "1a2b3c4d".to_owned()
            }
        );
        assert_eq!(
            classify_text("#v1A2B3C4D 0"),
            ControlText::TaggedVaultDecline {
                tag: "1a2b3c4d".to_owned()
            }
        );
        assert_eq!(
            classify_text("#Tdeadbeef 0"),
            ControlText::TaggedControlRequestDecline {
                tag: "deadbeef".to_owned()
            }
        );
        assert_eq!(
            classify_text("暂不 #tDEADBEEF"),
            ControlText::TaggedControlRequestDecline {
                tag: "deadbeef".to_owned()
            }
        );

        let id = Id::new();
        assert_eq!(
            parse_callback_data(&format!("a:{id}:1")),
            Some(CallbackAction::Approval {
                approval: id,
                kind: TagKind::Allow,
            })
        );
        assert_eq!(
            parse_callback_data(&format!("a:{id}:2")),
            Some(CallbackAction::Approval {
                approval: id,
                kind: TagKind::Always,
            })
        );
        assert_eq!(
            parse_callback_data(&format!("a:{id}:0")),
            Some(CallbackAction::Approval {
                approval: id,
                kind: TagKind::Deny,
            })
        );
        assert_eq!(
            parse_callback_data(&format!("q:{id}:2")),
            Some(CallbackAction::QuestionOption {
                question: id,
                index: 2,
            })
        );
        assert_eq!(
            parse_callback_data(&format!("q:{id}:s")),
            Some(CallbackAction::QuestionSkip { question: id })
        );
        assert_eq!(
            parse_callback_data(&format!("t:{id}:0")),
            Some(CallbackAction::ControlRequestDecline { request: id })
        );
        assert_eq!(
            parse_callback_data(&format!("v:{id}:0")),
            Some(CallbackAction::VaultDecline { request: id })
        );
        assert_eq!(parse_callback_data("invalid"), None);
    }

    #[test]
    fn a_card_inside_the_four_second_window_is_not_bare_answerable() {
        let (mut state, owner, _other, bot, chat, _run, question) = chat_question_state();
        let approvals: Vec<ApprovalView> = state.cold().approvals_iter().cloned().collect();
        let vaults: Vec<neha_record::state::VaultRequestView> = Vec::new();

        // Nothing has been delivered yet: the Question is still waiting in its
        // four-second batch window and a bare reply is an ordinary message.
        let (reply, _) = delivered_bare_reply(&state, owner, chat, &[], &approvals, &vaults);
        assert!(matches!(reply, BareReply::None));
        assert!(!settles_bare(&reply));

        // Once the outbound loop records the successful delivery, the Chat's
        // single card becomes bare-answerable.
        let delivered = [card(DeliveredCardKind::Question, question)];
        let (reply, live) =
            delivered_bare_reply(&state, owner, chat, &delivered, &approvals, &vaults);
        match reply {
            BareReply::TargetChat(Pending::Question {
                question: found, ..
            }) => assert_eq!(found, question),
            other => panic!("a delivered target-Chat card must be bare-answerable: {other:?}"),
        }
        assert_eq!(live, delivered);

        // A target-Chat Approval that has not been delivered is equally
        // unsettled: an unseen Approval never gets a silent yes.
        state.questions.remove(&question);
        if let Some(run) = state.runs.values_mut().next() {
            run.status = RunStatus::Running;
            run.question = None;
        }
        let (_run, approval) = add_chat_approval(&mut state, owner, bot, chat);
        let approvals: Vec<ApprovalView> = state.cold().approvals_iter().cloned().collect();
        let (reply, _) = delivered_bare_reply(&state, owner, chat, &[], &approvals, &vaults);
        assert!(matches!(reply, BareReply::None));
        let delivered = [card(DeliveredCardKind::Approval, approval.approval)];
        let (reply, _) = delivered_bare_reply(&state, owner, chat, &delivered, &approvals, &vaults);
        assert!(matches!(reply, BareReply::TargetChat(_)));
    }

    #[test]
    fn chat_and_shared_cards_together_require_a_numbered_tag() {
        let (mut state, owner, _other, bot, chat, chat_run, chat_question) = chat_question_state();
        let (_board, _board_run, board_question) =
            add_board_question(&mut state, owner, bot, "Board too?");
        let approvals: Vec<ApprovalView> = state.cold().approvals_iter().cloned().collect();
        let vaults: Vec<neha_record::state::VaultRequestView> = Vec::new();

        let both = [
            card(DeliveredCardKind::Question, chat_question),
            card(DeliveredCardKind::Question, board_question),
        ];
        let (reply, live) = delivered_bare_reply(&state, owner, chat, &both, &approvals, &vaults);
        assert!(
            matches!(reply, BareReply::Ambiguous),
            "one Chat card plus one Board card must ask for a numbered tag: {reply:?}"
        );
        assert!(!settles_bare(&reply));
        assert_eq!(live.len(), 2, "both live cards remain tracked");

        // With only the Chat card delivered, the same reply addresses it.
        let chat_only = [card(DeliveredCardKind::Question, chat_question)];
        let (reply, _) = delivered_bare_reply(&state, owner, chat, &chat_only, &approvals, &vaults);
        assert!(matches!(reply, BareReply::TargetChat(_)));

        // A target Chat Approval plus any shared live card is ambiguous too.
        state.questions.remove(&chat_question);
        if let Some(run) = state.runs.get_mut(&chat_run) {
            run.status = RunStatus::Running;
            run.question = None;
        }
        let (_run, approval) = add_chat_approval(&mut state, owner, bot, chat);
        let approvals: Vec<ApprovalView> = state.cold().approvals_iter().cloned().collect();
        let mixed = [
            card(DeliveredCardKind::Approval, approval.approval),
            card(DeliveredCardKind::Question, board_question),
        ];
        let (reply, _) = delivered_bare_reply(&state, owner, chat, &mixed, &approvals, &vaults);
        assert!(matches!(reply, BareReply::Ambiguous));
    }

    #[test]
    fn a_previous_target_chats_delivered_card_blocks_a_bare_reply() {
        let (mut state, owner, _other, bot, chat, _run, target_question) = chat_question_state();
        // A card delivered to the same connection for the Bot Chat it followed
        // before the target changed still counts as an unresolved delivered
        // card, so a bare reply must not settle the new target Chat's card.
        let old_chat = Id::new();
        state.chats.insert(
            old_chat,
            serde_json::from_value::<neha_record::state::ChatView>(serde_json::json!({
                "id": old_chat,
                "owner": owner,
                "bot": bot,
            }))
            .expect("a Chat view"),
        );
        let (_old_run, old_approval) = add_chat_approval(&mut state, owner, bot, old_chat);
        let approvals: Vec<ApprovalView> = state.cold().approvals_iter().cloned().collect();
        let vaults: Vec<neha_record::state::VaultRequestView> = Vec::new();
        let delivered = [
            card(DeliveredCardKind::Question, target_question),
            card(DeliveredCardKind::Approval, old_approval.approval),
        ];
        let (reply, live) =
            delivered_bare_reply(&state, owner, chat, &delivered, &approvals, &vaults);
        assert!(
            matches!(reply, BareReply::Ambiguous),
            "an old target Chat's delivered card must still make one bare reply ambiguous: {reply:?}"
        );
        assert_eq!(
            live, delivered,
            "the old target-Chad card is not dropped before the count"
        );

        // With only the old Chat's card, a bare reply is still not an answer:
        // it is a message for the current target Chat, and the old card stays
        // tracked until it is settled by its own tag or disappears.
        let only_old = [card(DeliveredCardKind::Approval, old_approval.approval)];
        let (reply, live) =
            delivered_bare_reply(&state, owner, chat, &only_old, &approvals, &vaults);
        assert!(matches!(reply, BareReply::CrossContainer));
        assert_eq!(live, only_old);
    }

    #[test]
    fn a_bare_reply_rechecks_answer_permission_and_credential_wait() {
        use neha_record::state::VaultRequestView;
        let (mut state, owner, other, bot, chat, _run, question) = chat_question_state();
        let approvals: Vec<ApprovalView> = state.cold().approvals_iter().cloned().collect();
        let vaults: Vec<VaultRequestView> = Vec::new();
        let delivered = [card(DeliveredCardKind::Question, question)];
        // Another User may not answer the owner's private Chat Question even
        // if the card were recorded as delivered to them.
        let (reply, live) =
            delivered_bare_reply(&state, other, chat, &delivered, &approvals, &vaults);
        assert!(matches!(reply, BareReply::None));
        assert!(live.is_empty(), "an unauthorised card is pruned");

        // A Credential card whose Run wait moved on is no longer answerable.
        state.questions.remove(&question);
        let run_id = state.runs.keys().next().copied().unwrap();
        let request = Id::new();
        {
            let run = state.runs.get_mut(&run_id).unwrap();
            run.status = RunStatus::Waiting;
            run.question = None;
            run.vault_request = None;
        }
        let vault = serde_json::from_value::<VaultRequestView>(serde_json::json!({
            "request": request,
            "run": run_id,
            "chat": chat,
            "bot": bot,
            "acting": owner,
            "step": 1,
            "index": 0,
            "call": "call-v",
            "kind": "secret",
            "name": "api-key",
            "label": "API key",
            "purpose": "call the service",
            "replace": null,
            "template": null,
            "schema": null,
            "defaults": null,
            "ephemeral_only": false,
            "granted_entry": null,
            "granted_persistent": false,
            "saved": false,
            "declined": false,
            "expired": false,
            "answered": false,
            "expires_at": null,
            "seq": "6",
        }))
        .expect("a Vault request view");
        let delivered_vault = [card(DeliveredCardKind::Vault, request)];
        let (reply, _) = delivered_bare_reply(
            &state,
            owner,
            chat,
            &delivered_vault,
            &approvals,
            std::slice::from_ref(&vault),
        );
        assert!(
            matches!(reply, BareReply::None),
            "a Credential request without the Run's active Vault wait is not answerable"
        );
        // With the Run waiting on this request and the right acting User, it
        // becomes the target Chat's single bare-answerable card.
        state.runs.get_mut(&run_id).unwrap().vault_request = Some(request);
        let (reply, _) =
            delivered_bare_reply(&state, owner, chat, &delivered_vault, &approvals, &[vault]);
        assert!(matches!(
            reply,
            BareReply::TargetChat(Pending::Vault { .. })
        ));
    }

    #[tokio::test]
    async fn missed_notices_survive_a_failed_digest_send_and_clear_after_success() {
        use std::time::Duration;

        use crate::server::test_support::channel_mock::MockChannel;
        use crate::server::test_support::{
            seed_channel_connection_for_test, server_for_test, start_with_clock,
        };

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let clock = Arc::new(neha::clock::ManualClock::default());
        let running = start_with_clock(home, 0, clock).await.unwrap();
        let (mock, base, mock_task) = MockChannel::start().await;
        let server = server_for_test(&running);
        let connection = seed_channel_connection_for_test(
            &running,
            Id::new(),
            "weixin",
            None,
            base,
            "wx-user",
            "token-1",
        )
        .await;
        server
            .channels
            .record_inbound(connection, "ctx", crate::channel::now_micros())
            .await
            .unwrap();
        let connection = server.channels.connection(connection).unwrap();
        server
            .channels
            .record_missed_notice(connection.id, "result", "First update".to_owned())
            .await;
        server
            .channels
            .record_missed_notice(connection.id, "task", "Second update".to_owned())
            .await;

        mock.fail_weixin_send(true);
        assert!(
            deliver_missed_notices(server, &connection, ChannelLocale::En)
                .await
                .is_err(),
            "a failed send reports the error to the caller"
        );
        assert_eq!(
            server.channels.missed_notices(connection.id).await.len(),
            2,
            "a failed send keeps every missed notice"
        );
        assert!(mock.sent_texts().is_empty());

        mock.fail_weixin_send(false);
        deliver_missed_notices(server, &connection, ChannelLocale::En)
            .await
            .unwrap();
        let sent = mock
            .wait_for_text(Duration::from_secs(2), |text| {
                text.contains("2 updates arrived")
            })
            .await;
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].contains("First update"), "{sent:?}");
        assert!(sent[0].contains("Second update"), "{sent:?}");
        assert!(
            server
                .channels
                .missed_notices(connection.id)
                .await
                .is_empty(),
            "a successful digest clears exactly the delivered notices"
        );

        // A card-keyed missed notice records once even when a restart rescan
        // sees the same still-pending card again.
        let card = Id::new();
        server
            .channels
            .record_missed_notice_for_card(
                connection.id,
                card,
                "approval",
                "Approval waiting".to_owned(),
            )
            .await;
        server
            .channels
            .record_missed_notice_for_card(
                connection.id,
                card,
                "approval",
                "Approval waiting".to_owned(),
            )
            .await;
        assert_eq!(
            server.channels.missed_notices(connection.id).await.len(),
            1,
            "a repeated startup rescan updates the same card's missed notice"
        );

        mock_task.abort();
        running.shutdown().await;
    }
}
