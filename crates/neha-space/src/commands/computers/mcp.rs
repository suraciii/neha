//! Owner-only Computer MCP configuration commands.
//!
//! A Computer's local MCP servers are the machine owner's own configuration:
//! they live in the Computer's config directory, never in the Space's Record,
//! and only the owner may read or replace them. Both commands run over the
//! Computer's channel under the same per-Computer lock a working-directory
//! change takes, so a configuration edit and a workspace change serialize.

use super::update::WORKSPACE_CHANGE_TIMEOUT;
use super::*;
use neha::computer::ComputerMcpServerConfig;

/// Reads one owner's Computer-local MCP server configuration.
pub(crate) async fn computer_mcp_config_get(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    let _change = context.locks.workspace_change(computer).await;
    let link = mcp_config_link(context, account, computer)?;
    let request = context.links.next_id();
    let answer = match tokio::time::timeout(WORKSPACE_CHANGE_TIMEOUT, link.mcp_config_get(request))
        .await
    {
        Ok(answer) => answer,
        Err(_) => {
            return Err(ApiError::unavailable(
                "the Computer did not answer the MCP configuration request in time; check that it is still connected, then try again",
            ));
        }
    };
    let (servers, error) = mcp_config_answer(answer, "read")?;
    Ok(mcp_config_outcome(servers, error))
}

/// Replaces one owner's Computer-local MCP server configuration.
///
/// The table is validated with the daemon's own limits before any frame is
/// sent, then the daemon saves it atomically and hot-reloads the servers. The
/// Space records nothing: a Set is an idempotent whole-table replacement, so
/// there is no event and no rollback.
pub(crate) async fn computer_mcp_config_set(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
    servers: Vec<ComputerMcpServerConfig>,
) -> Result<Outcome, ApiError> {
    // The same validation the daemon runs, so a giant or invalid table never
    // enters the Computer's channel.
    neha_computer::local::mcp::config_from_servers(&servers).map_err(ApiError::invalid_argument)?;
    let _change = context.locks.workspace_change(computer).await;
    let link = mcp_config_link(context, account, computer)?;
    let request = context.links.next_id();
    let answer = match tokio::time::timeout(
        WORKSPACE_CHANGE_TIMEOUT,
        link.mcp_config_set(request, servers),
    )
    .await
    {
        Ok(answer) => answer,
        Err(_) => {
            return Err(ApiError::unavailable(
                "the Computer did not answer the MCP configuration request in time; check that it is still connected, then try again",
            ));
        }
    };
    let (servers, error) = mcp_config_answer(answer, "change")?;
    Ok(mcp_config_outcome(servers, error))
}

/// Resolves one Computer whose owner may read or change its local MCP servers.
///
/// A non-owner is refused as if the Computer did not exist, so the command
/// never confirms a stranger's machine or its configuration. An SSH Computer
/// dials no daemon, a process-local Hosted Computer has no channel, and an
/// offline Computer has no live link; each gets a readable refusal before any
/// frame is sent.
fn mcp_config_link(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
) -> Result<Arc<ComputerLink>, ApiError> {
    let view = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?
    };
    if view.owner != account.id {
        return Err(ApiError::not_found("no such Computer"));
    }
    match view.kind.as_str() {
        "ssh" => {
            return Err(ApiError::invalid_argument(
                "an SSH Computer has no daemon channel and does not support Computer MCP; configure local MCP servers on a Local or Hosted Computer instead",
            ));
        }
        "hosted" if !context.links.hosted_workers() => {
            return Err(ApiError::invalid_argument(
                "this Hosted Computer runs inside the Space and has no daemon channel, so it cannot read or change Computer MCP servers",
            ));
        }
        "local" | "hosted" => {}
        _ => {
            return Err(ApiError::invalid_argument(
                "only a Local or hosted Computer can read or change Computer MCP servers",
            ));
        }
    }
    let link = context.links.link(computer).ok_or_else(|| {
        ApiError::invalid_argument(
            "This computer is offline. Connect it before reading or changing its MCP servers.",
        )
    })?;
    if link.channel_version() < neha::computer::COMPUTER_MCP_CHANNEL_VERSION {
        return Err(ApiError::invalid_argument(
            neha::computer::feature_unavailable_refusal(
                &view.name,
                neha::computer::ComputerFeature::ComputerMcp,
            ),
        ));
    }
    Ok(link)
}

/// Turns one Computer answer into the effective configuration or a refusal.
///
/// A daemon-side configuration error is data the Settings page shows beside
/// the current server list, so it travels in the result's `error` field. Only
/// a lost channel or an unexpected frame is a command error.
fn mcp_config_answer(
    answer: Answer,
    action: &str,
) -> Result<(Vec<ComputerMcpServerConfig>, Option<String>), ApiError> {
    match answer {
        Answer::McpConfig { servers, error } => Ok((servers, error)),
        Answer::Gone(_) => Err(ApiError::invalid_argument(format!(
            "This computer went offline before it could {action} its MCP servers. Connect it, then try again."
        ))),
        Answer::Failed(reason) => Err(ApiError::internal(format!(
            "the Computer refused the MCP configuration request: {reason}"
        ))),
        _ => Err(ApiError::internal(
            "the Computer answered the MCP configuration request with an unexpected frame",
        )),
    }
}

/// Builds the command outcome for one configuration result.
fn mcp_config_outcome(servers: Vec<ComputerMcpServerConfig>, error: Option<String>) -> Outcome {
    let mut result = json!({ "servers": servers });
    if let Some(error) = error {
        result["error"] = json!(error);
    }
    Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    }
}
