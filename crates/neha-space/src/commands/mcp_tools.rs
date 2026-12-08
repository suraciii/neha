//! Reading one MCP server's tools through the command surface.
//!
//! A successful listing is cached briefly per server and reader. Failures are
//! never cached, and a generation check keeps a discovery that raced a
//! credential, configuration, or package change from publishing stale tools.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::record::McpScope;
use serde_json::{Value, json};

use crate::identity::Account;
use crate::runs::{discover_server_tools, mcp_tool_fits_run};
use crate::server::ApiError;

use super::runs::CommandMcp;
use super::{CommandContext, MAX_COMMAND_RESULT_BYTES, Outcome, ensure_result_size};

/// How long one successful tool listing stays fresh.
const CACHE_TTL: Duration = Duration::from_secs(30);
/// The most reader/server pairs kept before expired or all entries are cleared.
const MAX_CACHE_ENTRIES: usize = 256;
/// The most tools one command shows.
const MAX_TOOLS_SHOWN: usize = 256;
/// The most description bytes one shown tool carries.
const MAX_TOOL_DESCRIPTION_BYTES: usize = 4 * 1024;

/// The process-local cache of successful MCP tool listings.
#[derive(Default)]
pub(crate) struct McpToolsCache {
    inner: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    generation: u64,
    entries: HashMap<(Id, Id), CachedTools>,
}

struct CachedTools {
    generation: u64,
    expires: Instant,
    result: Value,
}

impl McpToolsCache {
    /// Returns one fresh successful listing.
    pub(crate) fn get(&self, key: (Id, Id)) -> Option<Value> {
        let mut cache = self.inner.lock().expect("MCP tools cache");
        let entry = cache.entries.get(&key)?;
        if entry.generation != cache.generation || Instant::now() >= entry.expires {
            cache.entries.remove(&key);
            return None;
        }
        Some(entry.result.clone())
    }

    /// Captures the generation before a discovery begins.
    pub(crate) fn generation(&self) -> u64 {
        self.inner.lock().expect("MCP tools cache").generation
    }

    /// Caches a success only when no invalidating change raced its discovery.
    pub(crate) fn put(&self, key: (Id, Id), generation: u64, result: Value) {
        let mut cache = self.inner.lock().expect("MCP tools cache");
        if cache.generation != generation {
            return;
        }
        if cache.entries.len() >= MAX_CACHE_ENTRIES {
            let now = Instant::now();
            cache.entries.retain(|_, entry| entry.expires > now);
            if cache.entries.len() >= MAX_CACHE_ENTRIES {
                cache.entries.clear();
            }
        }
        cache.entries.insert(
            key,
            CachedTools {
                generation,
                expires: Instant::now() + CACHE_TTL,
                result,
            },
        );
    }

    /// Discards every listing after a credential, configuration, or package change.
    pub(crate) fn invalidate(&self) {
        let mut cache = self.inner.lock().expect("MCP tools cache");
        cache.generation = cache.generation.wrapping_add(1);
        cache.entries.clear();
    }
}

/// Lists the tools one visible server offers with the credential the caller uses.
pub(super) async fn mcp_tools(
    context: &CommandContext<'_>,
    account: &Account,
    server: Id,
) -> Result<Outcome, ApiError> {
    // Capture first: a change after this point either appears in the view read
    // below or invalidates the generation before the result can be cached.
    let generation = context.mcp_tools.generation();
    let view = {
        let state = context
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
    let key = (server, account.id);
    if let Some(result) = context.mcp_tools.get(key) {
        return Ok(read_outcome(result));
    }
    let discovered = discover_server_tools(
        context.state,
        context.local_plugins,
        context.secrets,
        Id::new(),
        account.id,
        &view,
        &CommandMcp {
            blobs: context.blobs,
            security: context.config.policy.security,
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
            return Ok(read_outcome(json!({
                "server": server,
                "connected": false,
                "reason": error.reason(),
                "tools": [],
            })));
        }
    };
    let mut tools = Vec::new();
    let mut truncated = false;
    let mut result = json!({
        "server": server,
        "connected": true,
        "tools": [],
    });
    let base_bytes = serde_json::to_vec(&result)
        .map_err(|_| ApiError::internal("bad command result"))?
        .len();
    // Reserve room for the optional `truncated` marker; the final check below
    // remains authoritative for the complete result.
    let mut used_bytes = base_bytes;
    let tool_budget = MAX_COMMAND_RESULT_BYTES.saturating_sub(64);
    for tool in discovered.tools {
        if tools.len() >= MAX_TOOLS_SHOWN {
            truncated = true;
            break;
        }
        if !mcp_tool_fits_run(&tool, discovered.credential.as_deref())
            || declaration_names_connection(&tool, &view)
        {
            continue;
        }
        let (description, description_truncated) = bounded_description(tool.description);
        truncated |= description_truncated;
        let shown = json!({"name": tool.name, "description": description});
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
    result["tools"] = Value::Array(tools);
    if truncated {
        result["truncated"] = json!(true);
    }
    ensure_result_size(
        &result,
        "the MCP tool list is too large to show in one response",
    )?;
    context.mcp_tools.put(key, generation, result.clone());

    Ok(read_outcome(result))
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

/// Whether a declaration would expose the server's address or configured
/// headers in the command's answer. Credential filtering is shared with Runs.
fn declaration_names_connection(
    tool: &crate::mcp::McpTool,
    server: &crate::state::McpServerView,
) -> bool {
    let carries = |value: &str| !value.is_empty() && crate::runs::declaration_carries(tool, value);
    server.url.as_deref().is_some_and(carries)
        || server.headers.values().any(|value| carries(value))
}

fn read_outcome(result: Value) -> Outcome {
    Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    }
}
