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
use neha_space_api::responses::{
    ComputerMcpConfigResult, ComputerMcpTestResult, ComputerMcpTestTool,
};

/// Maximum number of tools included in one `computer_mcp_test` answer.
const MAX_TEST_TOOLS: usize = 64;
/// Maximum UTF-8 byte length of a scrubbed `computer_mcp_test` failure message.
const MAX_TEST_ERROR_BYTES: usize = 512;
/// Maximum character length of a tool name in one test answer.
const MAX_TEST_NAME_CHARS: usize = 256;
/// Maximum character length of a tool description in one test answer.
const MAX_TEST_DESCRIPTION_CHARS: usize = 200;
/// Fallback message when the Space cannot verify the Computer's redaction set.
const REDACTION_WITHHELD_ERROR: &str = "the Computer MCP server failed to list its tools; the error detail was withheld because its redaction set could not be verified";

/// Reads one owner's Computer-local MCP server configuration.
pub(crate) async fn computer_mcp_config_get(
    context: &ComputersEnv<'_>,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    let _change = context.core.locks.workspace_change(computer).await;
    let link = mcp_config_link(context, account, computer)?;
    let request = context.computers.links.next_id();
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
    mcp_config_outcome(servers, error)
}

/// Replaces one owner's Computer-local MCP server configuration.
///
/// The table is validated with the daemon's own limits before any frame is
/// sent, then the daemon saves it atomically and hot-reloads the servers. The
/// Space records nothing: a Set is an idempotent whole-table replacement, so
/// there is no event and no rollback.
pub(crate) async fn computer_mcp_config_set(
    context: &ComputersEnv<'_>,
    account: &Account,
    computer: Id,
    servers: Vec<ComputerMcpServerConfig>,
) -> Result<Outcome, ApiError> {
    // The same validation the daemon runs, so a giant or invalid table never
    // enters the Computer's channel.
    neha_computer::local::mcp::config_from_servers(&servers).map_err(ApiError::invalid_argument)?;
    let _change = context.core.locks.workspace_change(computer).await;
    let link = mcp_config_link(context, account, computer)?;
    let request = context.computers.links.next_id();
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
    mcp_config_outcome(servers, error)
}

/// Tests one configured Computer-local MCP server live over the Computer's
/// daemon channel and returns its tool summary or a scrubbed failure reason.
///
/// Only the Computer's owner may test its local MCP servers. The command uses
/// the Computer's full cold-start budget (`COMPUTER_MCP_STARTUP_BUDGET`, while
/// the daemon enforces each server's `startup_timeout_secs`) and never writes
/// to the Space's Record. Every failure message and tool description passes
/// through the Computer's Vault exposure scrubber so no secret ever leaks.
pub(crate) async fn computer_mcp_test(
    context: &ComputersEnv<'_>,
    account: &Account,
    computer: Id,
    server: String,
) -> Result<Outcome, ApiError> {
    let server = server.trim().to_owned();
    neha_computer::local::mcp::validate_server_name(&server).map_err(ApiError::invalid_argument)?;
    let link = mcp_config_link(context, account, computer)?;

    let listed = link.mcp_list_live(&server).await;
    context.computers.links.notify_change(computer);

    // Resolve the Computer's exposed Vault values *after* the daemon answers so
    // any secret exposed during a slow cold start is also covered. Fail closed:
    // if the redaction set cannot be verified, withhold tool entries and error text.
    let scrubber = neha_bot::run::redaction::redaction_values(
        context.core.state,
        context.core.store.backend(),
        Some(context.secrets.provider_keys),
        account.id,
        computer,
        &neha_vault::VaultSelection::default(),
    )
    .await
    .map(|values| neha_bot::run::redaction::Scrubbed::from_secret_values(None, &values));

    let result = match listed {
        Ok(tools) => {
            let tool_count = u32::try_from(tools.len()).unwrap_or(u32::MAX);
            let shown = match scrubber.as_ref() {
                Some(scrubber) => tools
                    .into_iter()
                    .take(MAX_TEST_TOOLS)
                    .map(|tool| ComputerMcpTestTool {
                        name: clean_test_text(&scrubber.text(&tool.name), MAX_TEST_NAME_CHARS),
                        description: clean_test_text(
                            &scrubber.text(&tool.description),
                            MAX_TEST_DESCRIPTION_CHARS,
                        ),
                    })
                    .collect(),
                None => Vec::new(),
            };
            ComputerMcpTestResult {
                server,
                connected: true,
                tool_count,
                tools: shown,
                error: None,
            }
        }
        Err(raw_error) => {
            let error = match scrubber.as_ref() {
                Some(scrubber) => {
                    let scrubbed = scrubber.text(&raw_error);
                    let bounded = crate::computer_link::truncate_utf8_bytes(
                        scrubbed.trim(),
                        MAX_TEST_ERROR_BYTES,
                    );
                    if bounded.is_empty() {
                        "the Computer MCP server failed to list its tools".to_owned()
                    } else {
                        bounded.to_owned()
                    }
                }
                None => REDACTION_WITHHELD_ERROR.to_owned(),
            };
            ComputerMcpTestResult {
                server,
                connected: false,
                tool_count: 0,
                tools: Vec::new(),
                error: Some(error),
            }
        }
    };
    let result = serde_json::to_value(result)
        .map_err(|error| ApiError::internal(format!("serialize computer_mcp_test: {error}")))?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

fn clean_test_text(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let single_line = trimmed
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = single_line.chars();
    let bounded: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{bounded}…")
    } else {
        bounded
    }
}

/// Resolves one Computer whose owner may read or change its local MCP servers.
///
/// A non-owner is refused as if the Computer did not exist, so the command
/// never confirms a stranger's machine or its configuration. An SSH Computer
/// dials no daemon, a process-local Hosted Computer has no channel, and an
/// offline Computer has no live link; each gets a readable refusal before any
/// frame is sent.
fn mcp_config_link(
    context: &ComputersEnv<'_>,
    account: &Account,
    computer: Id,
) -> Result<Arc<ComputerLink>, ApiError> {
    let view = {
        let state = context
            .core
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
        "hosted" if !context.computers.links.hosted_workers() => {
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
    let link = context.computers.links.link(computer).ok_or_else(|| {
        ApiError::invalid_argument(
            "This computer is offline. Connect it before reading or changing its MCP servers.",
        )
    })?;
    if !link.has_capability(neha::computer::COMPUTER_MCP_CAPABILITY) {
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
fn mcp_config_outcome(
    servers: Vec<ComputerMcpServerConfig>,
    error: Option<String>,
) -> Result<Outcome, ApiError> {
    Outcome::typed(
        None,
        ComputerMcpConfigResult { servers, error },
        Vec::new(),
        Vec::new(),
    )
}
