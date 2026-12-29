//! Routes the Memory entries to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one memory command.
pub(super) async fn dispatch(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::MemoryList { bot } => memory_list_command(context, account, bot).await,
        CommandCall::MemorySave {
            bot,
            kind,
            scope,
            scope_id,
            text,
            replaces,
        } => {
            memory_save(
                context,
                account,
                command_id,
                fingerprint,
                bot,
                kind,
                scope,
                scope_id,
                text,
                replaces,
            )
            .await
        }
        CommandCall::MemoryRemove { bot, memory } => {
            memory_remove(context, account, command_id, fingerprint, bot, memory).await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
