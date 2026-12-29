//! Routes the Automations to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one automation command.
pub(super) async fn dispatch(
    context: &AutomationEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::AutomationList { bot } => automation_list(context, account.id, bot).await,
        CommandCall::AutomationCreate(arguments) => {
            automation_create(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::AutomationUpdate(arguments) => {
            automation_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::AutomationRemove { work } => {
            automation_remove(context, account, command_id, fingerprint, work).await
        }
        CommandCall::AutomationRun { work } => {
            automation_run(context, account, command_id, fingerprint, work).await
        }
        CommandCall::AutomationHistory { work, limit } => {
            automation_history(context, account.id, work, limit).await
        }
        CommandCall::AutomationWebhookSecretGenerate(arguments) => {
            automation_webhook_secret_generate(context, account, arguments).await
        }
        CommandCall::AutomationWebhookTest(arguments) => {
            automation_webhook_test(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::AutomationFire(arguments) => {
            automation_fire(context, account, command_id, fingerprint, arguments).await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
