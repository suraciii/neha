//! Routes the Attention list, Chat suggestions, and Digest to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one attention command.
pub(super) async fn dispatch(
    context: &CommandContext<'_>,
    account: &Account,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::AttentionList => attention::attention_list_command(context, account).await,
        CommandCall::ChatSuggestions { bot, locale } => {
            suggestions::chat_suggestions(context, account, bot, locale.as_deref()).await
        }
        CommandCall::DigestSnapshot { locale } => {
            attention::digest_snapshot(context, account, locale.as_deref()).await
        }
        CommandCall::DigestAck { up_to_seq } => {
            attention::digest_ack(context, account, up_to_seq).await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
