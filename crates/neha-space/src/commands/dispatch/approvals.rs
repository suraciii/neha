//! Routes the approval decisions and exceptions, Questions, control handoffs, and Rules to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one approvals command.
pub(super) async fn dispatch(
    context: &ApprovalsEnv<'_>,
    account: &Account,
    source_channel: Option<neha::record::MessageSourceChannel>,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::ApprovalExceptionAdd { effect, text } => {
            approval_exceptions::add(context, account, command_id, fingerprint, effect, text).await
        }
        CommandCall::ApprovalExceptionRemove { id } => {
            approval_exceptions::remove(context, account, command_id, fingerprint, id).await
        }
        CommandCall::ApprovalExceptionToggle { id, enabled } => {
            approval_exceptions::toggle(context, account, command_id, fingerprint, id, enabled)
                .await
        }
        CommandCall::ApprovalList { chat } => {
            approvals::approval_list_command(context, account, chat).await
        }
        CommandCall::ApprovalDecide {
            approval,
            allow,
            lasting,
            outgoing_draft,
        } => {
            approval_decide(
                context,
                account,
                command_id,
                fingerprint,
                approval,
                allow,
                lasting,
                outgoing_draft,
            )
            .await
        }
        CommandCall::QuestionDecide { question, decision } => {
            question_decide(
                context,
                account,
                command_id,
                fingerprint,
                question,
                decision,
                source_channel,
            )
            .await
        }
        CommandCall::QuestionList { conversation } => {
            questions::question_list_command(context, account, conversation).await
        }
        CommandCall::ControlDecide {
            run,
            request,
            take_control,
            handled,
        } => {
            control_decide(
                context,
                account,
                command_id,
                fingerprint,
                run,
                request,
                take_control,
                handled.unwrap_or(false),
                source_channel,
            )
            .await
        }
        CommandCall::ControlRelease { bot } => {
            control_release(
                context,
                account,
                command_id,
                fingerprint,
                bot,
                source_channel,
            )
            .await
        }
        CommandCall::RuleList { bot } => approvals::rule_list_command(context, account, bot),
        CommandCall::RuleAdd {
            bot,
            computer,
            effect,
            tool,
            command_prefix,
            path_prefix,
            skill,
            script,
            server,
        } => {
            rule_add(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                bot,
                effect,
                RuleInput {
                    computer,
                    tool,
                    command_prefix,
                    path_prefix,
                    skill,
                    script,
                    server,
                },
            )
            .await
        }
        CommandCall::RuleRemove { rule } => {
            rule_remove(context, account, command_id, fingerprint, rule).await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
