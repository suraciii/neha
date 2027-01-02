//! Routes the MCP servers, apps, tools, OAuth, and Bot MCP grants to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one mcp command.
pub(super) async fn dispatch(
    context: &McpEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::McpAdd(arguments) => {
            mcp_add(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::McpPreviewUrl(request) => mcp_preview_url(context, account, request).await,
        CommandCall::McpList => mcp_list(context, account).await,
        CommandCall::McpTools { server } => mcp_tools(context, account, server).await,
        CommandCall::McpAppCall(arguments) => {
            mcp_app::mcp_app_call(context, account, arguments).await
        }
        CommandCall::McpAppResource(arguments) => {
            mcp_app::mcp_app_resource(context, account, arguments).await
        }
        CommandCall::McpRemove { server } => {
            mcp_remove(context, account, command_id, fingerprint, server).await
        }
        CommandCall::McpConnect { server, credential } => {
            mcp_connect(
                context,
                account,
                command_id,
                fingerprint,
                server,
                credential,
            )
            .await
        }
        CommandCall::McpDisconnect(arguments) => {
            mcp_disconnect(
                context,
                account,
                command_id,
                fingerprint,
                arguments.server,
                arguments.clear_legacy_space,
            )
            .await
        }
        CommandCall::McpSignInStart(arguments) => {
            mcp_sign_in_start(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::McpSignInStatus { sign_in } => {
            mcp_sign_in_status(context, account, sign_in).await
        }
        CommandCall::McpSignInFinish {
            sign_in,
            code,
            state,
            path,
            iss,
        } => mcp_sign_in_finish(context, account, sign_in, code, state, path, iss).await,
        CommandCall::McpOAuthClientSet {
            server,
            scope,
            client_id,
            client_secret,
            scopes,
            auth_method,
            send_resource,
        } => {
            oauth_client::mcp_oauth_client_set(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                server,
                scope,
                client_id,
                client_secret,
                scopes,
                auth_method,
                send_resource,
            )
            .await
        }
        CommandCall::McpOAuthClientClear { server, scope } => {
            oauth_client::mcp_oauth_client_clear(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                server,
                scope,
            )
            .await
        }
        CommandCall::McpOAuthInfo { server } => {
            oauth_client::mcp_oauth_info(context, account, server).await
        }
        CommandCall::BotMcpEnable { bot, server } | CommandCall::BotMcpDisable { bot, server } => {
            let enabled = matches!(command, CommandCall::BotMcpEnable { .. });
            bot_mcp(
                context,
                account,
                command_id,
                fingerprint,
                bot,
                server,
                enabled,
            )
            .await
        }
        CommandCall::BotMcpCredentialSet {
            bot,
            server,
            credential,
        } => {
            bot_mcp_credential_set(
                context,
                account,
                command_id,
                fingerprint,
                bot,
                server,
                credential,
            )
            .await
        }
        CommandCall::BotMcpCredentialClear { bot, server } => {
            bot_mcp_credential_clear(context, account, command_id, fingerprint, bot, server).await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
