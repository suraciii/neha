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
use crate::mcp::McpTool;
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
/// The most description bytes one cached declaration keeps for the app relay.
const MAX_CACHE_DESCRIPTION_BYTES: usize = 1024;
/// The most bytes every cached declaration list may retain together.
const MAX_CACHE_BYTES: usize = 8 * 1024 * 1024;

/// One tool declaration as the app relay keeps it.
///
/// The relay needs only the name, the visibility, the destructive hint, and a
/// bounded description. The input schema and any longer prose stay out of the
/// cache, so a server cannot make the Space retain megabytes per entry.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CachedTool {
    /// The tool's original name.
    pub(crate) name: String,
    /// What the tool does, bounded.
    pub(crate) description: String,
    /// Whether an app may call the tool.
    pub(crate) app_visible: bool,
    /// Whether the server marks a call as changing data.
    pub(crate) destructive_hint: bool,
}

impl CachedTool {
    /// The bytes this declaration retains.
    fn bytes(&self) -> usize {
        self.name.len() + self.description.len() + 64
    }
}

/// Bounds one tool's description to what the confirmation row may show.
fn cached_description(description: &str) -> String {
    if description.len() <= MAX_CACHE_DESCRIPTION_BYTES {
        return description.to_owned();
    }
    let mut end = MAX_CACHE_DESCRIPTION_BYTES - 3;
    while !description.is_char_boundary(end) {
        end -= 1;
    }
    let mut bounded = description[..end].to_owned();
    bounded.push_str("...");

    bounded
}

/// Removes the credential and the connection data a server may have printed
/// into a declaration before the entry is cached.
///
/// The cached description is truncated, so a secret must be removed before
/// the cut: a fragment left behind by truncation is no longer a form the
/// confirmation scrubber can recognize.
fn scrubbed_declaration(
    text: &str,
    credential: &str,
    view: &crate::state::McpServerView,
) -> String {
    let mut values = Vec::new();
    if !credential.is_empty() {
        values.push(credential.to_owned());
    }
    if let Some(url) = &view.url {
        values.push(url.clone());
    }
    values.extend(view.headers.values().cloned());
    values.retain(|value| !value.is_empty());
    values.sort_unstable();
    values.dedup();
    // One pass over the original text: applying one `replace` per value would
    // let a later pass match inside the marker an earlier pass inserted, and
    // a short shared value could grow without bound before the 1 KiB cut.
    super::runs::scrubbed_credential_text(
        text,
        credential,
        super::runs::Scrubbed {
            token: None,
            values: &values,
        },
    )
}

/// Projects one discovered declaration into the bounded cache entry.
pub(crate) fn cached_tool(
    tool: &McpTool,
    credential: Option<&str>,
    view: &crate::state::McpServerView,
) -> CachedTool {
    let credential = credential.unwrap_or_default();
    CachedTool {
        // The name is the identifier the relay matches and sends to the
        // server; only the description is display data the cache may scrub.
        name: tool.name.clone(),
        description: cached_description(&scrubbed_declaration(&tool.description, credential, view)),
        app_visible: tool.app_visible,
        destructive_hint: tool.destructive_hint,
    }
}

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
    /// The command's answer, once one was built. An app's discovery fills only
    /// the tools, so a later listing still discovers and answers.
    result: Option<Value>,
    /// The full declaration list, before either reader's filter: the answer
    /// shows the Model's tools, and the app relay finds its own in this list.
    tools: Vec<CachedTool>,
    /// The credential the discovery used. An app relay that would answer with
    /// another credential must discover again instead of applying one
    /// account's declarations to another's call.
    credential: Option<String>,
}

impl McpToolsCache {
    /// Returns one fresh successful listing.
    pub(crate) fn get(&self, key: (Id, Id)) -> Option<Value> {
        let mut cache = self.inner.lock().expect("MCP tools cache");
        cache.fresh(key)?.result.clone()
    }

    /// Returns one fresh listing's tools and the credential it was discovered
    /// with, when the discovery cached them.
    ///
    /// A listing's answer is not needed here: an app may call a tool the Model
    /// never sees, so the entry keeps the declarations whatever built it.
    pub(crate) fn tools(&self, key: (Id, Id)) -> Option<(Vec<CachedTool>, Option<String>)> {
        let mut cache = self.inner.lock().expect("MCP tools cache");
        let entry = cache.fresh(key)?;
        Some((entry.tools.clone(), entry.credential.clone()))
    }

    /// Captures the generation before a discovery begins.
    pub(crate) fn generation(&self) -> u64 {
        self.inner.lock().expect("MCP tools cache").generation
    }

    /// Caches a listing's answer and tools only when no invalidating change
    /// raced its discovery.
    pub(crate) fn put(
        &self,
        key: (Id, Id),
        generation: u64,
        result: Value,
        tools: Vec<CachedTool>,
        credential: Option<String>,
    ) {
        self.insert(key, generation, Some(result), tools, credential);
    }

    /// Caches the tools one discovery found, without a listing answer.
    pub(crate) fn put_tools(
        &self,
        key: (Id, Id),
        generation: u64,
        tools: Vec<CachedTool>,
        credential: Option<String>,
    ) {
        self.insert(key, generation, None, tools, credential);
    }

    /// Inserts one entry under the cache's generation and size bounds.
    fn insert(
        &self,
        key: (Id, Id),
        generation: u64,
        result: Option<Value>,
        tools: Vec<CachedTool>,
        credential: Option<String>,
    ) {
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
        // The entry limit alone would let 256 entries keep every description
        // and schema a server sent. A byte budget over the bounded
        // declarations keeps the cache's retained memory small.
        let retained: usize = cache.entries.values().map(CachedTools::bytes).sum();
        let incoming = tools.iter().map(CachedTool::bytes).sum::<usize>()
            + result.as_ref().map_or(0, |value| value.to_string().len());
        if incoming > MAX_CACHE_BYTES {
            // One oversized entry would outlive the whole budget; leaving it
            // uncached costs a later discovery, not the Space's memory.
            return;
        }
        if retained.saturating_add(incoming) > MAX_CACHE_BYTES {
            cache
                .entries
                .retain(|_, entry| entry.expires > Instant::now());
            let retained: usize = cache.entries.values().map(CachedTools::bytes).sum();
            if retained.saturating_add(incoming) > MAX_CACHE_BYTES {
                cache.entries.clear();
            }
        }
        cache.entries.insert(
            key,
            CachedTools {
                generation,
                expires: Instant::now() + CACHE_TTL,
                result,
                tools,
                credential,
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

impl CachedTools {
    /// The bytes one entry retains.
    fn bytes(&self) -> usize {
        self.tools.iter().map(CachedTool::bytes).sum::<usize>()
            + self
                .result
                .as_ref()
                .map_or(0, |value| value.to_string().len())
    }
}

impl Cache {
    /// Returns one entry that did not expire and no invalidation outlived.
    fn fresh(&mut self, key: (Id, Id)) -> Option<&CachedTools> {
        let stale = {
            let entry = self.entries.get(&key)?;
            entry.generation != self.generation || Instant::now() >= entry.expires
        };
        if stale {
            self.entries.remove(&key);
            return None;
        }

        self.entries.get(&key)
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
    // The entry keeps every declaration the discovery found, before either
    // reader's filter: the app relay calls a tool the Model never sees.
    let declared_tools: Vec<CachedTool> = discovered
        .tools
        .iter()
        .map(|tool| cached_tool(tool, discovered.credential.as_deref(), &view))
        .collect();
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
        // Only a tool the Model is offered appears in the listing; an app-only
        // tool stays callable through the app relay.
        if !tool.model_visible
            || !mcp_tool_fits_run(&tool, discovered.credential.as_deref())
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
    context.mcp_tools.put(
        key,
        generation,
        result.clone(),
        declared_tools,
        discovered.credential.clone(),
    );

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
