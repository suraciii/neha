//! The process-local cache of MCP tool listings and Run tool declarations.
//!
//! The command surface and a Run's tool offer share one cache and one
//! invalidation generation, so a credential, configuration, or package change
//! discards both readers' stale declarations together.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::id::Id;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::mcp::{McpCredentialOwner, McpTool};
use crate::vault::SecretSet;

/// One cached entry's key: the server and the credential slot that discovered
/// it. A Bot identity and a personal identity never share an entry, and two
/// members acting through the same shared Bot share its Bot-identity entry.
pub(crate) type CacheKey = (Id, Option<McpCredentialOwner>);

/// How long one successful tool listing stays fresh.
const CACHE_TTL: Duration = Duration::from_secs(30);
/// The most reader/server pairs kept before expired or all entries are cleared.
const MAX_CACHE_ENTRIES: usize = 256;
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
    entries: HashMap<CacheKey, CachedTools>,
    run_entries: HashMap<CacheKey, CachedRunTools>,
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
    pub(crate) fn get(&self, key: CacheKey) -> Option<Value> {
        let mut cache = self.inner.lock().expect("MCP tools cache");
        cache.fresh(key)?.result.clone()
    }

    /// Returns one fresh listing's tools and the credential it was discovered
    /// with, when the discovery cached them.
    ///
    /// A listing's answer is not needed here: an app may call a tool the Model
    /// never sees, so the entry keeps the declarations whatever built it.
    pub(crate) fn tools(&self, key: CacheKey) -> Option<(Vec<CachedTool>, Option<String>)> {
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
        key: CacheKey,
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
        key: CacheKey,
        generation: u64,
        tools: Vec<CachedTool>,
        credential: Option<String>,
    ) {
        self.insert(key, generation, None, tools, credential);
    }

    /// Inserts one entry under the cache's generation and size bounds.
    fn insert(
        &self,
        key: CacheKey,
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
        key: CacheKey,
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
        key: CacheKey,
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
    fn fresh(&mut self, key: CacheKey) -> Option<&CachedTools> {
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
    fn fresh_run(&mut self, key: CacheKey) -> Option<&CachedRunTools> {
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
