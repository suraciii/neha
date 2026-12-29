//! Routes the Skills, Bot Skills, and Skill drafts to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one skill command.
pub(super) async fn dispatch(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::SkillAdd(arguments) => {
            skill_add(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::SkillList { bot } => {
            read(context.state(), |state| skills_list(state, account.id, bot))
        }
        CommandCall::SkillDetail { skill, script } => {
            skill_detail(context, account, skill, script).await
        }
        CommandCall::SkillUpdate(arguments) => {
            skill_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::SkillRemove { skill } => {
            skill_remove(context, account, command_id, fingerprint, skill).await
        }
        CommandCall::BotSkillEnable { bot, skill }
        | CommandCall::BotSkillDisable { bot, skill } => {
            let enabled = matches!(command, CommandCall::BotSkillEnable { .. });
            bot_skill(
                context,
                account,
                command_id,
                fingerprint,
                bot,
                skill,
                enabled,
            )
            .await
        }
        CommandCall::SkillDraftConfirm(arguments) => {
            skill_draft_confirm(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::SkillDraftDismiss(arguments) => {
            skill_draft_dismiss(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::SkillDraftShow(show) => skill_draft_show(context, account, show.draft).await,
        CommandCall::SkillSaveUndo(arguments) => {
            skill_save_undo(context, account, command_id, fingerprint, arguments).await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
