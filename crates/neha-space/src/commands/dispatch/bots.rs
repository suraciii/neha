//! Routes the Bots, Bot templates, and temporary Bot chat links to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one bots command.
pub(super) async fn dispatch(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::BotCreate(arguments) => {
            bot_create(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::BotMove { bot, computer } => {
            bot_move(context, account, command_id, fingerprint, bot, computer).await
        }
        CommandCall::BotUpdate(arguments) => {
            bot_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::BotSharing(arguments) => {
            bot_sharing(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::BotDelete { bot } => {
            bot_delete(context, account, command_id, fingerprint, bot).await
        }
        CommandCall::BotList => bot_list(context, account).await,
        CommandCall::BotShow { bot } => bot_show(context, account, bot).await,
        CommandCall::BotTemplateExport(arguments) => {
            bot_template::bot_template_export(context, account, command_id, fingerprint, arguments)
                .await
        }
        CommandCall::BotTemplatePreview(arguments) => {
            bot_template::bot_template_preview(context, account, command_id, fingerprint, arguments)
                .await
        }
        CommandCall::BotTemplateImport(arguments) => {
            bot_template_import::bot_template_import(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::BotTemplatePublish(arguments) => {
            bot_template_link::bot_template_publish(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::BotTemplateStatus(arguments) => {
            bot_template_link::bot_template_status(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::BotTemplateRevoke(arguments) => {
            bot_template_link::bot_template_revoke(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::BotTempChatCreate(arguments) => {
            bot_temp_chat_link::bot_temp_chat_create(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::BotTempChatStatus(arguments) => {
            bot_temp_chat_link::bot_temp_chat_status(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::BotTempChatRevoke(arguments) => {
            bot_temp_chat_link::bot_temp_chat_revoke(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
