//! Routes the Space settings, feature flags, web search, Users, and quotas to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one accounts command.
pub(super) async fn dispatch(
    context: &AccountsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::WebSearchGet => web_search::web_search_get(context, account).await,
        CommandCall::WebSearchTest { personal } => {
            web_search::web_search_test(context, account, personal).await
        }
        CommandCall::SpaceWebSearchSet {
            config,
            api_key,
            clear_api_key,
        } => {
            web_search::space_web_search_set(
                context,
                account,
                command_id,
                fingerprint,
                config,
                api_key,
                clear_api_key,
            )
            .await
        }
        CommandCall::PersonalWebSearchSet {
            config,
            api_key,
            clear_api_key,
        } => {
            web_search::personal_web_search_set(
                context,
                account,
                command_id,
                fingerprint,
                config,
                api_key,
                clear_api_key,
            )
            .await
        }
        CommandCall::SpaceSettings => space_settings(context, Some(account.id)).await,
        CommandCall::SpaceInfo => space_info::space_info_command(context).await,
        CommandCall::FeatureFlags => feature_flags::feature_flags_command(context, account).await,
        CommandCall::LabsSet(input) => {
            feature_flags::labs_set_command(context, account, command_id, fingerprint, input).await
        }
        CommandCall::SpaceUpdate {
            welcome_bot,
            automations_paused,
            allow_personal_providers,
        } => {
            space_update(
                context,
                account,
                command_id,
                fingerprint,
                welcome_bot,
                automations_paused,
                allow_personal_providers,
            )
            .await
        }
        CommandCall::SpaceLimitsUpdate {
            max_concurrent_runs_per_bot,
            max_concurrent_subagents,
            automations_concurrent,
        } => {
            space_limits_update(
                context,
                account,
                command_id,
                fingerprint,
                max_concurrent_runs_per_bot,
                max_concurrent_subagents,
                automations_concurrent,
            )
            .await
        }
        CommandCall::SpaceQuotasUpdate {
            hosted_computers_per_user,
            hosted_computers_per_space,
        } => {
            space_quotas_update(
                context,
                account,
                command_id,
                fingerprint,
                hosted_computers_per_user,
                hosted_computers_per_space,
            )
            .await
        }
        CommandCall::UserList => user_list(context).await,
        CommandCall::UserSetRole { user, role } => {
            user_set_role(context, account, command_id, fingerprint, user, role).await
        }
        CommandCall::UserTransfer { user } => {
            user_transfer(context, account, command_id, fingerprint, user).await
        }
        CommandCall::UsageSummary(arguments) => {
            billing::usage_summary(context, account, arguments).await
        }
        CommandCall::QuotaStatus => billing::quota_status(context, account).await,
        CommandCall::SpaceQuotaGet => billing::space_quota_get(context, account).await,
        CommandCall::SpaceQuotaDefaultSet(arguments) => {
            billing::space_quota_default_set(context, account, command_id, fingerprint, arguments)
                .await
        }
        CommandCall::SpaceQuotaMemberSet(arguments) => {
            billing::space_quota_member_set(context, account, command_id, fingerprint, arguments)
                .await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
