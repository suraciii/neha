//! Routes the notification mutes, preferences, presence, and read state to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one preferences command.
pub(super) async fn dispatch(
    context: &PreferencesEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::NotificationList => notification_list(context, account),
        CommandCall::NotificationMute { scope, muted } => {
            notification_mute(context, account, command_id, fingerprint, scope, muted).await
        }
        CommandCall::PreferenceList => preferences::preference_list(context, account).await,
        CommandCall::PreferenceSet { in_flight_mode } => {
            preferences::preference_set(context, account, command_id, fingerprint, in_flight_mode)
                .await
        }
        CommandCall::PreferenceApprovalModeSet { approval_mode } => {
            preferences::preference_set_approval_mode(
                context,
                account,
                command_id,
                fingerprint,
                approval_mode,
            )
            .await
        }
        CommandCall::SpaceReviewModelSet { model } => {
            preferences::space_review_model_set(context, account, command_id, fingerprint, model)
                .await
        }
        CommandCall::PresenceReport {
            active,
            conversation,
            thread,
        } => presence_report(context, account, active, conversation, thread),
        CommandCall::ReadStateList => read_state::read_state_list(context, account).await,
        CommandCall::ReadMark {
            conversation,
            thread,
            seq,
        } => read_state::read_mark(context, account, conversation, thread, seq).await,
        CommandCall::ReadMarkUnread {
            conversation,
            thread,
            unread,
        } => read_state::read_mark_unread(context, account, conversation, thread, unread).await,
        CommandCall::ReadMarkAllThreads { conversation } => {
            read_state::read_mark_all_threads(context, account, conversation).await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
