//! Recording native live-voice smalltalk without starting a Run.
//!
//! A native Talker answers smalltalk itself. That exchange belongs in the 1:1
//! Chat's history, but it starts no Run: the Talker records one User Message
//! and, only when the assistant's answer completed, one Bot Message in the
//! same command transaction. The user never passes through `MessageSend`,
//! which would start a Run; the wait guard keeps smalltalk out of a Chat where
//! the listener must answer a wait on screen instead.

use neha::id::Id;
use serde_json::json;

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::conversation::drafts::MessageDraft;
use neha_record::state::waits::{ActiveWait, active_waits_for_chat};

use super::authority::question_answerable_by_voice;
use super::{
    Outcome, append_confirming, context::env::MemberEnv, fingerprint, message_bot,
    recorded_outcome, replay_owned,
};

/// The canonical payload hashed for a smalltalk command's fingerprint.
///
/// Both texts are part of it, so reusing a command id with another reply or
/// another transcription conflicts instead of replaying an earlier record.
#[derive(serde::Serialize)]
struct SmallTalkFingerprint<'a> {
    command: &'static str,
    account: Id,
    chat: Id,
    user: &'a str,
    assistant: Option<&'a str>,
}

/// Records one native voice smalltalk turn in a 1:1 Chat.
///
/// Returns the recorded outcome: one User `MessageAdded` and, when
/// `assistant_text` is `Some`, one Bot `MessageAdded` in the same command
/// transaction. No Run is queued, `Outcome::queued` is always empty, and the
/// Bot Message names no Run. A turn whose only output was interrupted passes
/// `None` so only the User Message is recorded.
///
/// The Chat must be a 1:1 Chat the Account owns and may use its Bot in; a Group
/// or Board is refused. A pending Approval, Credential request, screen wait, or
/// answerable foreground Question refuses the write, so a sole Question is
/// answered through `QuestionDecide` instead; a background Run's Question
/// stays on its Card and does not block small talk. A Run standing aside
/// because the listener holds the screen's control does not refuse the write.
/// A repeated command id with the same texts returns
/// the recorded outcome without writing again; the same command id with other
/// texts conflicts.
pub(crate) async fn record_small_talk(
    context: &MemberEnv<'_>,
    account: &Account,
    command_id: Id,
    chat: Id,
    user_text: String,
    assistant_text: Option<String>,
) -> Result<Outcome, ApiError> {
    context.admit_write(account.id, true).await?;
    let core = context.core;
    let fingerprint =
        smalltalk_fingerprint(account.id, chat, &user_text, assistant_text.as_deref())?;
    if let Some(outcome) = replay_owned(core.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    check_texts(&user_text, assistant_text.as_deref())?;
    let bot = message_bot(core.state, chat, account.id, false, false)?;
    // The Bot's gate is the lock every writer that opens a wait holds, so the
    // wait read and the append form one step: either a wait already exists and
    // nothing is written, or it can appear only after this command commits.
    let _gate = core.runs.gate(bot.id).await;
    if let Some(outcome) = replay_owned(core.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    {
        let state = core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        // A Run standing aside because the listener holds the screen is not a
        // wait card: the microphone stays live and small talk still records.
        let blocked = active_waits_for_chat(&*state, chat)
            .into_iter()
            .find(|(run, wait)| {
                if matches!(
                    wait,
                    ActiveWait::Screen(screen)
                        if screen.reason == neha::record::RunWaitReason::Control
                ) {
                    return false;
                }
                !(matches!(wait, ActiveWait::Question(_))
                    && state
                        .runs
                        .get(run)
                        .is_some_and(|run| !question_answerable_by_voice(&state, run)))
            });
        if let Some((run, wait)) = blocked {
            return Err(smalltalk_blocked(run, &wait));
        }
    }

    let user_message = Id::new();
    let assistant_message = assistant_text.as_ref().map(|_| Id::new());
    let mut drafts = vec![
        MessageDraft::user_send(account.id, chat, user_message, user_text)
            .run(None)
            .runs(Vec::new())
            .mentions(Vec::new())
            .all_bots(false)
            .into_draft(),
    ];
    if let Some(text) = assistant_text {
        let message = assistant_message.expect("an assistant reply has its Message");
        drafts.push(
            MessageDraft::bot_message(bot.id, account.id, chat, message, text, None, None)
                .into_draft(),
        );
    }
    let result = json!({
        "message": user_message,
        "bot_message": assistant_message,
        "chat": chat,
        "sender": account.id,
    });
    let appended = append_confirming(
        core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        Vec::new(),
    )
    .await?;
    if appended.existing {
        drop(_gate);
        return recorded_outcome(core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Returns the stable fingerprint that names one smalltalk turn.
fn smalltalk_fingerprint(
    account: Id,
    chat: Id,
    user_text: &str,
    assistant_text: Option<&str>,
) -> Result<String, ApiError> {
    fingerprint(&SmallTalkFingerprint {
        command: "voice.smalltalk",
        account,
        chat,
        user: user_text,
        assistant: assistant_text,
    })
}

/// Refuses text a Message or Bot reply cannot carry.
fn check_texts(user_text: &str, assistant_text: Option<&str>) -> Result<(), ApiError> {
    if user_text.contains('\0') {
        return Err(ApiError::invalid_argument(
            "a voice smalltalk Message cannot contain NUL",
        ));
    }
    if user_text.trim().is_empty() {
        return Err(ApiError::invalid_argument(
            "a voice smalltalk Message needs text",
        ));
    }
    if let Some(text) = assistant_text {
        if text.contains('\0') {
            return Err(ApiError::invalid_argument(
                "a voice smalltalk reply cannot contain NUL",
            ));
        }
        if text.trim().is_empty() {
            return Err(ApiError::invalid_argument(
                "a voice smalltalk reply needs text",
            ));
        }
    }
    Ok(())
}

/// Refuses smalltalk while a blocking wait is open in the Chat.
fn smalltalk_blocked(run: Id, wait: &ActiveWait) -> ApiError {
    tracing::info!(
        target: "neha::voice",
        event = "voice.smalltalk.blocked",
        run_id = %run,
        wait = wait.kind(),
        "voice smalltalk was refused while the Chat waits on screen"
    );
    ApiError::conflict(
        "the Bot is waiting for an answer on screen; smalltalk is recorded only when no wait is open",
    )
}
