//! Routes the Computers and their background processes to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one computers command.
pub(super) async fn dispatch(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::ComputerAdd {
            code,
            grant_primary,
        } => {
            computer_add(
                context,
                account,
                command_id,
                fingerprint,
                code,
                grant_primary.unwrap_or(true),
            )
            .await
        }
        CommandCall::ComputerList => list_computers(context, account.id).await,
        CommandCall::BackgroundProcessList(filter) => {
            processes::background_process_list(context, account.id, filter).await
        }
        CommandCall::BackgroundProcessInspect(request) => {
            processes::background_process_inspect(context, account.id, request).await
        }
        CommandCall::BackgroundProcessStop(request) => {
            processes::background_process_stop(context, account.id, request).await
        }
        CommandCall::DeferredWakeList(request) => {
            deferred_wake::list(context, account.id, request).await
        }
        CommandCall::DeferredWakeCancel(request) => {
            deferred_wake::cancel(context, account.id, request).await
        }
        CommandCall::ComputerCreate(arguments) => {
            computer_create(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ComputerUpdate(arguments) => {
            computer_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ComputerExecutionPolicySet { computer, policy } => {
            computer_execution_policy_set(
                context,
                account,
                command_id,
                fingerprint,
                computer,
                policy,
            )
            .await
        }
        CommandCall::ComputerAppGrantRevoke { computer, app_id } => {
            computer_app_grant_revoke(context, account, command_id, fingerprint, computer, app_id)
                .await
        }
        CommandCall::ComputerAppForegroundPolicySet {
            computer,
            require_foreground_consent,
        } => {
            computer_app_foreground_policy_set(
                context,
                account,
                command_id,
                fingerprint,
                computer,
                require_foreground_consent,
            )
            .await
        }
        CommandCall::ComputerSetUpdatePolicy { computer, policy } => {
            computer_set_update_policy(context, account, command_id, fingerprint, computer, policy)
                .await
        }
        CommandCall::ComputerApplyUpdate { computer } => {
            computer_apply_update(context, account, computer).await
        }
        CommandCall::ComputerPermissionRequest {
            computer,
            permission,
            open_settings,
        } => {
            computer_permission_request(context, account, computer, permission, open_settings).await
        }
        CommandCall::ComputerMcpConfigGet { computer } => {
            computer_mcp_config_get(context, account, computer).await
        }
        CommandCall::ComputerMcpConfigSet { computer, servers } => {
            let servers = servers.into_iter().map(Into::into).collect();
            computer_mcp_config_set(context, account, computer, servers).await
        }
        CommandCall::ComputerMcpTest { computer, server } => {
            computer_mcp_test(context, account, computer, server).await
        }
        CommandCall::ComputerRename { computer, name } => {
            computer_rename(context, account, command_id, fingerprint, computer, name).await
        }
        CommandCall::ComputerReset { computer } => {
            computer_reset(context, account, command_id, fingerprint, computer).await
        }
        CommandCall::ComputerRevoke { computer } => {
            computer_revoke(context, account, computer).await
        }
        CommandCall::ComputerGrantAdd { computer, bot } => {
            computer_grant_add(
                context,
                account,
                command_id,
                fingerprint,
                computer,
                bot,
                true,
            )
            .await
        }
        CommandCall::ComputerGrantRemove { computer, bot } => {
            computer_grant_remove(context, account, command_id, fingerprint, computer, bot).await
        }
        CommandCall::ComputerCapabilities => computer_capabilities(context, account).await,
        CommandCall::ComputerWake { computer } => computer_wake(context, account, computer).await,
        CommandCall::ComputerStop { computer } => computer_stop(context, account, computer).await,
        CommandCall::ComputerAdminInventory => computer_admin_inventory(context, account),
        CommandCall::ComputerAdminStop { computer } => {
            computer_admin_stop(context, account, computer).await
        }
        CommandCall::ComputerDelete { computer } => {
            computer_delete(context, account, command_id, fingerprint, computer).await
        }
        CommandCall::ComputerSshProbe(arguments) => {
            computer_ssh_probe(context, account, arguments).await
        }
        CommandCall::ComputerSshCreate(arguments) => {
            computer_ssh_create(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ComputerSshUpdate(arguments) => {
            computer_ssh_update(context, account, command_id, fingerprint, arguments).await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
