//! Reading one MCP server's tools through the command surface.
//!
//! A successful listing is cached briefly per server and reader. Failures are
//! never cached, and a generation check keeps a discovery that raced a
//! credential, configuration, or package change from publishing stale tools.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::record::McpScope;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::commands::runs::{discover_server_tools, mcp_tool_fits_run, server_secret_set};
use crate::error::ApiError;
use crate::identity::Account;
use crate::mcp::McpTool;
use crate::vault::SecretSet;
use neha_space_api::responses::{McpTool as McpToolResponse, McpToolsResult};

use super::{CommandContext, MAX_COMMAND_RESULT_BYTES, Outcome, ensure_result_size};
use crate::commands::runs::CommandMcp;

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
/// The most Run discovery entries kept before expired or all entries are cleared.
const MAX_RUN_CACHE_ENTRIES: usize = 128;
/// The most bytes Run discovery caches may retain together.
const MAX_RUN_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// One tool declaration as the app relay keeps it.
///
/// The relay needs only the name, the visibility, the destructive hint, and a
/// bounded description. The input schema and any longer prose stay out of the
/// cache, so a server cannot make the Space retain megabytes per entry.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CachedTool {
    /// The tool's original name.
    pub(crate) name: String,
    /// What the tool does, already scrubbed once and bounded.
    pub(crate) description: String,
    /// Whether the description still carried an unredactable secret after
    /// scrubbing, so the app relay must refuse confirming this tool.
    pub(crate) description_refused: bool,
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

/// Projects one discovered declaration into the bounded cache entry.
///
/// The description is scrubbed once through the server's compiled [`SecretSet`]
/// before truncation, so a secret crossing the 1 KiB cut leaves no prefix and
/// the app relay never re-scrubs already-inserted `[redacted]` markers.
pub(crate) fn cached_tool(tool: &McpTool, secrets: &SecretSet) -> CachedTool {
    let scrubbed = secrets.scrub_text(&tool.description);
    let description_refused = secrets.contains_unredacted_in_text(&scrubbed);
    let description = if description_refused {
        String::new()
    } else {
        cached_description(&scrubbed)
    };
    CachedTool {
        // The name is the identifier the relay matches and sends to the
        // server; only the description is display data the cache may scrub.
        name: tool.name.clone(),
        description,
        description_refused,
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
    run_entries: HashMap<(Id, Id), CachedRunTools>,
}

/// Full tool declarations cached briefly for consecutive Run tool discovery.
///
/// Shares the cache's [`Cache::generation`] and [`McpToolsCache::invalidate`]
/// so any credential, configuration, or plugin change discards stale tools
/// immediately, while verifying the exact URL, headers, and a SHA-256 digest
/// of the bearer credential without retaining plaintext secrets in the cache.
struct CachedRunTools {
    generation: u64,
    expires: Instant,
    url: String,
    headers: BTreeMap<String, String>,
    credential_present: bool,
    credential_digest: [u8; 32],
    tools: Arc<[McpTool]>,
    truncated: bool,
    bytes: usize,
}

fn credential_fingerprint(credential: Option<&str>) -> (bool, [u8; 32]) {
    match credential {
        Some(token) => (true, Sha256::digest(token.as_bytes()).into()),
        None => (false, [0_u8; 32]),
    }
}

impl CachedRunTools {
    fn estimate_bytes(url: &str, headers: &BTreeMap<String, String>, tools: &[McpTool]) -> usize {
        let header_bytes: usize = headers.iter().map(|(k, v)| k.len() + v.len() + 32).sum();
        let tool_bytes: usize = tools
            .iter()
            .map(|tool| {
                tool.name.len()
                    + tool.description.len()
                    + tool.ui_resource.as_ref().map_or(0, String::len)
                    + serde_json::to_vec(&tool.input_schema).map_or(0, |bytes| bytes.len())
                    + 128
            })
            .sum();
        url.len() + header_bytes + tool_bytes + 160
    }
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

    /// Returns fresh full tool declarations for a Run when the entry matches
    /// the exact server URL, configured headers, and bearer credential digest.
    pub(crate) fn run_tools(
        &self,
        key: (Id, Id),
        url: &str,
        headers: &BTreeMap<String, String>,
        credential: Option<&str>,
    ) -> Option<(Arc<[McpTool]>, bool)> {
        let (credential_present, credential_digest) = credential_fingerprint(credential);
        let mut cache = self.inner.lock().expect("MCP tools cache");
        let entry = cache.fresh_run(key)?;
        if entry.url == url
            && entry.headers == *headers
            && entry.credential_present == credential_present
            && entry.credential_digest == credential_digest
        {
            Some((Arc::clone(&entry.tools), entry.truncated))
        } else {
            None
        }
    }

    /// Caches full Run tool declarations only when no invalidating change raced
    /// discovery and the entry fits within the Run cache byte budget.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn put_run_tools(
        &self,
        key: (Id, Id),
        generation: u64,
        url: String,
        headers: BTreeMap<String, String>,
        credential: Option<&str>,
        tools: Arc<[McpTool]>,
        truncated: bool,
    ) {
        // Compute the entry's byte estimate and credential digest before
        // acquiring the mutex so large tool schemas never stall other readers.
        let incoming = CachedRunTools::estimate_bytes(&url, &headers, &tools);
        if incoming > MAX_RUN_CACHE_BYTES {
            return;
        }
        let (credential_present, credential_digest) = credential_fingerprint(credential);
        let mut cache = self.inner.lock().expect("MCP tools cache");
        if cache.generation != generation {
            return;
        }
        // Exclude any existing entry for `key` from count and retained-byte
        // accounting when overwriting it in place.
        cache.run_entries.remove(&key);
        let now = Instant::now();
        if cache.run_entries.len() >= MAX_RUN_CACHE_ENTRIES {
            cache.run_entries.retain(|_, entry| entry.expires > now);
            if cache.run_entries.len() >= MAX_RUN_CACHE_ENTRIES {
                cache.run_entries.clear();
            }
        }
        let retained: usize = cache.run_entries.values().map(|entry| entry.bytes).sum();
        if retained.saturating_add(incoming) > MAX_RUN_CACHE_BYTES {
            cache.run_entries.retain(|_, entry| entry.expires > now);
            let retained: usize = cache.run_entries.values().map(|entry| entry.bytes).sum();
            if retained.saturating_add(incoming) > MAX_RUN_CACHE_BYTES {
                cache.run_entries.clear();
            }
        }
        cache.run_entries.insert(
            key,
            CachedRunTools {
                generation,
                expires: now + CACHE_TTL,
                url,
                headers,
                credential_present,
                credential_digest,
                tools,
                truncated,
                bytes: incoming,
            },
        );
    }

    /// Discards every listing after a credential, configuration, or package change.
    pub(crate) fn invalidate(&self) {
        let mut cache = self.inner.lock().expect("MCP tools cache");
        cache.generation = cache.generation.wrapping_add(1);
        cache.entries.clear();
        cache.run_entries.clear();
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

    /// Returns one Run discovery entry that did not expire and no invalidation outlived.
    fn fresh_run(&mut self, key: (Id, Id)) -> Option<&CachedRunTools> {
        let stale = {
            let entry = self.run_entries.get(&key)?;
            entry.generation != self.generation || Instant::now() >= entry.expires
        };
        if stale {
            self.run_entries.remove(&key);
            return None;
        }

        self.run_entries.get(&key)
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
    let generation = context.mcp_tools().generation();
    let view = {
        let state = context
            .state()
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
    if let Some(result) = context.mcp_tools().get(key) {
        return Ok(read_outcome(result));
    }
    let deployment = context.deployment_plugins().await?;
    let discovered = discover_server_tools(
        context.secrets(),
        account.id,
        &view,
        &CommandMcp {
            security: context.config().policy.security.clone(),
            oauth: context.oauth(),
            deployment: &deployment.oauth_clients,
            mcp_tools: Some(context.mcp_tools()),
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
    context.mcp_tools().put(
        key,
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
