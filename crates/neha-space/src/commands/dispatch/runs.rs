//! Routes the Runs and Subagents to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one runs command.
pub(super) async fn dispatch(
    context: &RunsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::SubagentList { chat, limit } => {
            crate::commands::subagents::list(context, account, chat, limit).await
        }
        CommandCall::SubagentShow { subagent } => {
            crate::commands::subagents::show(context, account, subagent).await
        }
        CommandCall::SubagentStop { subagent } => {
            crate::commands::subagents::stop(context, account, command_id, fingerprint, subagent)
                .await
        }
        CommandCall::RunStop { run } => {
            run_stop(context, account, command_id, fingerprint, run).await
        }
        CommandCall::RunShow { run } => run_show(context, account, run).await,
        CommandCall::RunUsage { run } => run_usage(context, account, run).await,
        CommandCall::RunContext { run } => run_context(context, account, run).await,
        CommandCall::RunList(arguments) => run_list(context, account, arguments).await,
        CommandCall::BotActiveRuns(arguments) => bot_active_runs(context, account, arguments).await,
        CommandCall::RunTrace(arguments) => run_trace(context, account, arguments).await,
        CommandCall::RunItemDetail(arguments) => run_item_detail(context, account, arguments).await,
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
