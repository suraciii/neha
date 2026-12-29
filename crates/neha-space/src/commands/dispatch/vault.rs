//! Routes the Vault entries and requests to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one vault command.
pub(super) async fn dispatch(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::VaultList { chat } => vault_list_command(context, account, chat).await,
        CommandCall::VaultSet(arguments) => {
            vault_set(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::VaultRemove { entry } => {
            vault_remove(context, account, command_id, fingerprint, entry).await
        }
        CommandCall::VaultSubmit { request, value } => {
            vault_submit(
                context,
                account,
                command_id,
                fingerprint,
                request,
                Some(value),
                None,
                None,
                None,
                false,
            )
            .await
        }
        CommandCall::VaultSubmitScoped(submission) => {
            vault_submit(
                context,
                account,
                command_id,
                fingerprint,
                submission.request,
                submission.value,
                submission.secrets,
                submission.values,
                submission.grant,
                submission.ephemeral,
            )
            .await
        }
        CommandCall::VaultDecline { request } => {
            vault_decline(context, account, command_id, fingerprint, request).await
        }
        CommandCall::VaultUpdate(arguments) => {
            vault_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::VaultReplace {
            entry,
            value,
            secrets,
        } => {
            vault_replace(
                context,
                account,
                command_id,
                fingerprint,
                entry,
                value,
                secrets,
            )
            .await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
