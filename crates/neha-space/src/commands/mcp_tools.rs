//! Reading one MCP server's tools through the command surface.
//!
//! A successful listing is cached briefly per server and reader. Failures are
//! never cached, and a generation check keeps a discovery that raced a
//! credential, configuration, or package change from publishing stale tools.

use neha::id::Id;
use neha::record::McpScope;
use serde_json::Value;

use crate::error::ApiError;
use crate::identity::Account;
use neha_space_api::responses::{McpTool as McpToolResponse, McpToolsResult};

use super::mcp_discovery::{
    CachedTool, CommandMcp, cached_tool, discover_server_tools, mcp_tool_fits_run,
    selected_mcp_credential_owner, server_secret_set,
};
use super::{MAX_COMMAND_RESULT_BYTES, McpEnv, Outcome, ensure_result_size};

/// The most tools one command shows.
const MAX_TOOLS_SHOWN: usize = 256;
/// The most description bytes one shown tool carries.
const MAX_TOOL_DESCRIPTION_BYTES: usize = 4 * 1024;

/// Lists the tools one visible server offers with the credential the caller uses.
pub(super) async fn mcp_tools(
    context: &McpEnv<'_>,
    account: &Account,
    server: Id,
) -> Result<Outcome, ApiError> {
    // Capture first: a change after this point either appears in the view read
    // below or invalidates the generation before the result can be cached.
    let generation = context.plugins.mcp_tools.generation();
    let view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .mcp(server)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such MCP server"))?;
        let visible = match view.scope {
            McpScope::Space => true,
            McpScope::User => view.user == Some(account.id),
        };
        if !visible {
            return Err(ApiError::not_found("no such MCP server"));
        }
        view
    };
    let key = (
        server,
        selected_mcp_credential_owner(context.secrets.provider_keys, server, account.id, None)
            .await?,
    );
    let deployment = context.plugins.snapshot(context.core.config).await?;
    // The anonymous cache entry is shared by every reader without a
    // credential, but a member's personal OAuth client override makes the
    // server require their sign-in. Check the reader before reusing it.
    if key.1.is_none()
        && crate::mcp::anonymous_requires_sign_in(
            &view,
            &deployment.oauth_clients,
            Some(account.id),
        )
    {
        return Outcome::read(McpToolsResult {
            server,
            connected: false,
            tools: Vec::new(),
            reason: Some("auth_required".to_owned()),
            truncated: None,
        });
    }
    if let Some(result) = context.plugins.mcp_tools.get(key) {
        return Ok(read_outcome(result));
    }
    let discovered = discover_server_tools(
        context.secrets.provider_keys,
        account.id,
        None,
        &view,
        &CommandMcp {
            security: context.core.config.policy.security.clone(),
            oauth: context.secrets.oauth,
            deployment: &deployment.oauth_clients,
            mcp_tools: Some(context.plugins.mcp_tools),
        },
    )
    .await;
    let discovered = match discovered {
        Ok(discovered) => discovered,
        Err(error) => {
            crate::metrics::install().mcp_discovery_failure(match view.transport() {
                neha::record::McpTransport::StreamableHttp => "http",
                neha::record::McpTransport::Stdio => "stdio",
            });
            return Outcome::read(McpToolsResult {
                server,
                connected: false,
                tools: Vec::new(),
                reason: Some(error.reason().to_owned()),
                truncated: None,
            });
        }
    };
    let mut tools = Vec::new();
    let mut truncated = discovered.truncated;
    let secrets = server_secret_set(&discovered.credential, &view);
    // The entry keeps every declaration the discovery found, before either
    // reader's filter: the app relay calls a tool the Model never sees.
    let declared_tools: Vec<CachedTool> = discovered
        .tools
        .iter()
        .map(|tool| cached_tool(tool, &secrets))
        .collect();
    let mut result = McpToolsResult {
        server,
        connected: true,
        tools: Vec::new(),
        reason: None,
        truncated: None,
    };
    let base_bytes = serde_json::to_vec(&result)
        .map_err(|_| ApiError::internal("bad command result"))?
        .len();
    // Reserve room for the optional `truncated` marker; the final check below
    // remains authoritative for the complete result.
    let mut used_bytes = base_bytes;
    let tool_budget = MAX_COMMAND_RESULT_BYTES.saturating_sub(64);
    for tool in discovered.tools.iter() {
        if tools.len() >= MAX_TOOLS_SHOWN {
            truncated = true;
            break;
        }
        // Only a tool the Model is offered appears in the listing; an app-only
        // tool stays callable through the app relay.
        if !tool.model_visible || !mcp_tool_fits_run(tool, &secrets) {
            continue;
        }
        let (description, description_truncated) = bounded_description(tool.description.clone());
        truncated |= description_truncated;
        let shown = McpToolResponse {
            name: tool.name.clone(),
            description: Some(description),
        };
        let shown_bytes = serde_json::to_vec(&shown)
            .map_err(|_| ApiError::internal("bad command result"))?
            .len();
        let separator = usize::from(!tools.is_empty());
        if used_bytes + separator + shown_bytes > tool_budget {
            truncated = true;
            break;
        }
        used_bytes += separator + shown_bytes;
        tools.push(shown);
    }
    result.tools = tools;
    if truncated {
        result.truncated = Some(true);
    }
    let outcome = Outcome::read(result)?;
    ensure_result_size(
        &outcome.result,
        "the MCP tool list is too large to show in one response",
    )?;
    context.plugins.mcp_tools.put(
        (server, discovered.credential.owner()),
        generation,
        outcome.result.clone(),
        declared_tools,
        discovered.credential.token().map(str::to_owned),
    );

    Ok(outcome)
}

/// Bounds one description without splitting a UTF-8 character.
fn bounded_description(description: String) -> (String, bool) {
    if description.len() <= MAX_TOOL_DESCRIPTION_BYTES {
        return (description, false);
    }
    let mut end = MAX_TOOL_DESCRIPTION_BYTES - 3;
    while !description.is_char_boundary(end) {
        end -= 1;
    }
    let mut bounded = description[..end].to_owned();
    bounded.push_str("...");

    (bounded, true)
}

fn read_outcome(result: Value) -> Outcome {
    Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    }
}
