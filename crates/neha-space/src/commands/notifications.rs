//! Recorded notification preferences and live desktop presence.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, NotificationScope};
use neha_space_api::responses::{
    NotificationListResult, NotificationMuteEntry, NotificationMuteResult,
};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::State;

use super::{Outcome, PreferencesEnv, append, json_error, replay_owned};

pub(super) fn notification_list(
    context: &PreferencesEnv<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let mut mutes = state
        .notification_mutes
        .iter()
        .filter(|((user, _), _)| *user == account.id)
        .map(|((_, scope), muted)| (*scope, *muted))
        .collect::<Vec<_>>();
    mutes.sort_unstable();
    Outcome::read(NotificationListResult {
        mutes: mutes
            .into_iter()
            .map(|(scope, muted)| NotificationMuteEntry { scope, muted })
            .collect(),
    })
}

pub(super) async fn notification_mute(
    context: &PreferencesEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    scope: NotificationScope,
    muted: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_scope(&state, account.id, scope)?;
    }
    let result =
        serde_json::to_value(NotificationMuteResult { scope, muted }).map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::NotificationMuted,
            Author::User(account.id),
            json!({"user": account.id, "scope": scope, "muted": muted}),
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return super::recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

fn validate_scope(state: &State, user: Id, scope: NotificationScope) -> Result<(), ApiError> {
    match scope {
        NotificationScope::Space => {}
        NotificationScope::Group { group } => {
            if !state.user_in_group(group, user) {
                return Err(ApiError::not_found("no such Group"));
            }
        }
        NotificationScope::Board { board } => {
            state
                .reads_board(board, user)
                .ok_or_else(|| ApiError::not_found("no such Board"))?;
        }
        NotificationScope::Bot { bot } => {
            if state.can_use_bot(bot, user).is_none() {
                return Err(ApiError::not_found("no such Bot"));
            }
        }
    }
    Ok(())
}

pub(super) fn presence_report(
    context: &PreferencesEnv<'_>,
    account: &Account,
    active: bool,
    conversation: Option<Id>,
    thread: Option<Id>,
) -> Result<Outcome, ApiError> {
    if active
        && conversation.is_some_and(|conversation| {
            !context
                .core
                .state
                .read()
                .map(|state| state.reads_conversation(conversation, account.id))
                .unwrap_or(false)
        })
    {
        return Err(ApiError::not_found("no such Conversation"));
    }
    context.delivery.presence.report_thread(
        account.id,
        context.connection,
        active,
        conversation,
        thread,
    );
    Ok(Outcome {
        committed: None,
        result: Value::Object(serde_json::Map::new()),
        queued: Vec::new(),
        events: Vec::new(),
    })
}
