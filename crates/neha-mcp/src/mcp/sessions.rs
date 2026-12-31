//! The Streamable HTTP MCP sessions one Space process keeps for its Runs.
//!
//! One Run calls its MCP tools through one initialized session per server
//! identity: the URL, the credential digest, and the configured headers. A
//! rotated credential or changed headers is a different identity, so an older
//! session is never reused after the Space stops sending its token. The
//! identity also names the Run, so two Runs never share a session.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use neha::id::Id;
use sha2::{Digest as _, Sha256};

use super::{McpClient, McpError};

/// How many Runs one Space process keeps MCP sessions for at once.
///
/// A Run that finishes leaves its entry behind; the cap and the idle timeout
/// below bound what those entries can hold without a cleanup hook at Run end.
const MAX_CACHED_SESSIONS: usize = 256;

/// How long an idle cached session stays usable without a call.
const IDLE_SESSION_TTL: Duration = Duration::from_secs(10 * 60);

/// How often the background reaper sweeps the cache for idle sessions.
const REAPER_INTERVAL: Duration = Duration::from_secs(30);

/// The identity of one cached session, within one Run.
#[derive(Clone, PartialEq, Eq)]
struct SessionKey {
    /// The Run whose actions share the session.
    scope: Id,
    /// The server's address, as configured.
    url: String,
    /// The digest of the bearer token the session was opened with.
    credential_digest: Vec<u8>,
    /// The configured headers the session was opened with, in sorted order.
    headers: Vec<(String, String)>,
    /// The deployment's egress policy the pool was built under.
    security: crate::SecurityPolicy,
}

impl SessionKey {
    /// Builds the identity one call names.
    fn new(
        scope: Id,
        url: &str,
        credential: Option<&str>,
        headers: &BTreeMap<String, String>,
        security: &crate::SecurityPolicy,
    ) -> Self {
        let digest = Sha256::digest(credential.unwrap_or_default().as_bytes());
        Self {
            scope,
            url: url.to_owned(),
            credential_digest: digest.as_slice().to_vec(),
            headers: headers
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            security: security.clone(),
        }
    }

    /// Whether two identities name the same Run's server apart from the
    /// credential, so a rotation replaces the older session.
    fn same_server(&self, other: &Self) -> bool {
        self.scope == other.scope
            && self.url == other.url
            && self.headers == other.headers
            && self.security == other.security
    }
}

/// One cached client and when a call last used it.
struct CachedSession {
    key: SessionKey,
    client: Arc<tokio::sync::Mutex<McpClient>>,
    last_used: Instant,
}

/// Returns the process-wide cache of MCP sessions.
fn sessions() -> &'static Mutex<Vec<CachedSession>> {
    static SESSIONS: OnceLock<Mutex<Vec<CachedSession>>> = OnceLock::new();

    SESSIONS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Drops every session in one cache idle for at least [`IDLE_SESSION_TTL`].
///
/// Expired entries leave the cache lock before they are dropped, so tearing
/// down one client's HTTP pool never blocks a concurrent lookup.
fn evict_expired_in(cache: &Mutex<Vec<CachedSession>>, now: Instant) {
    let expired = {
        let mut sessions = cache.lock().unwrap_or_else(|error| error.into_inner());
        let mut expired = Vec::new();
        let mut index = 0;
        while index < sessions.len() {
            if now.saturating_duration_since(sessions[index].last_used) >= IDLE_SESSION_TTL {
                expired.push(sessions.swap_remove(index));
            } else {
                index += 1;
            }
        }
        expired
    };
    drop(expired);
}

/// Drops every cached session idle for at least [`IDLE_SESSION_TTL`].
pub(super) fn evict_expired(now: Instant) {
    evict_expired_in(sessions(), now);
}

/// Immediately drops every cached MCP session belonging to one ended Run scope
/// so its credentials do not linger until the idle reaper sweep.
pub fn forget_session_scope(scope: Id) {
    forget_session_scope_in(sessions(), scope);
}

fn forget_session_scope_in(cache: &Mutex<Vec<CachedSession>>, scope: Id) {
    let removed = {
        let mut sessions = cache.lock().unwrap_or_else(|error| error.into_inner());
        let mut removed = Vec::new();
        let mut index = 0;
        while index < sessions.len() {
            if sessions[index].key.scope == scope {
                removed.push(sessions.swap_remove(index));
            } else {
                index += 1;
            }
        }
        removed
    };
    drop(removed);
}

/// Starts the process-wide idle-session reaper once.
///
/// The reaper is a named OS thread rather than a Tokio task, so the sweep
/// does not depend on any one runtime staying alive. It wakes every
/// [`REAPER_INTERVAL`] and drops sessions idle for [`IDLE_SESSION_TTL`], so a
/// credential held by an idle cache lives at most that timeout plus one sweep.
///
/// # Errors
///
/// Returns [`McpError::Unreachable`] when the reaper thread could not start: a
/// cache without its reaper would keep an idle credential past the timeout, so
/// the call fails instead of degrading silently.
fn ensure_reaper() -> Result<(), McpError> {
    static REAPER: OnceLock<bool> = OnceLock::new();
    let started = *REAPER.get_or_init(|| {
        match std::thread::Builder::new()
            .name("neha-mcp-session-reaper".to_owned())
            .spawn(|| {
                loop {
                    std::thread::sleep(REAPER_INTERVAL);
                    evict_expired(Instant::now());
                }
            }) {
            Ok(_) => true,
            Err(error) => {
                tracing::warn!(
                    target: "neha::mcp",
                    event = "mcp.reaper_failed",
                    %error,
                    "the MCP session reaper could not start"
                );
                false
            }
        }
    });
    if started {
        Ok(())
    } else {
        Err(McpError::Unreachable(
            "the MCP session cache could not start its reaper".to_owned(),
        ))
    }
}

/// Returns the cached client for one Run's server identity, creating it on
/// first use.
///
/// The client is not opened here: a caller locks it and calls
/// [`McpClient::open`], which is a no-op once the session is open and
/// re-handshakes transparently when the server reports the session gone. A
/// credential rotation (a different digest) replaces the entry for the same
/// Run and server, so the old session can never be reached again.
///
/// # Errors
///
/// Returns [`McpError::Protocol`] when the address is invalid or refused by
/// the deployment's outbound policy, and the pool failure
/// [`McpClient::new`] reports.
pub fn session_client(
    scope: Id,
    url: &str,
    credential: Option<&str>,
    headers: &BTreeMap<String, String>,
    security: crate::SecurityPolicy,
) -> Result<Arc<tokio::sync::Mutex<McpClient>>, McpError> {
    ensure_reaper()?;
    let key = SessionKey::new(scope, url, credential, headers, &security);
    let now = Instant::now();
    evict_expired(now);
    let rotated = {
        let mut sessions = sessions().lock().unwrap_or_else(|error| error.into_inner());
        if let Some(cached) = sessions.iter_mut().find(|cached| cached.key == key) {
            cached.last_used = now;
            return Ok(Arc::clone(&cached.client));
        }
        let mut rotated = Vec::new();
        let mut index = 0;
        while index < sessions.len() {
            if sessions[index].key.same_server(&key) {
                rotated.push(sessions.swap_remove(index));
            } else {
                index += 1;
            }
        }
        rotated
    };
    drop(rotated);
    // Build outside the cache lock: the first client for a policy loads the
    // process TLS pool.
    let http = super::http::shared_http_client(&security)?;
    let client =
        McpClient::with_http_client(url, credential, security, http)?.with_headers(headers);
    let client = Arc::new(tokio::sync::Mutex::new(client));
    let removed = {
        let mut sessions = sessions().lock().unwrap_or_else(|error| error.into_inner());
        // Another call may have cached the same identity while the lock was free.
        if let Some(cached) = sessions.iter_mut().find(|cached| cached.key == key) {
            cached.last_used = now;
            return Ok(Arc::clone(&cached.client));
        }
        // A concurrent call may have cached another credential for the same
        // Run and server while the lock was free: remove it so only the
        // current credential entry remains.
        let mut removed = Vec::new();
        let mut index = 0;
        while index < sessions.len() {
            if sessions[index].key.same_server(&key) {
                removed.push(sessions.swap_remove(index));
            } else {
                index += 1;
            }
        }
        sessions.push(CachedSession {
            key,
            client: Arc::clone(&client),
            last_used: now,
        });
        while sessions.len() > MAX_CACHED_SESSIONS {
            let Some(oldest) = sessions
                .iter()
                .enumerate()
                .min_by_key(|(_, session)| session.last_used)
                .map(|(index, _)| index)
            else {
                break;
            };
            removed.push(sessions.swap_remove(oldest));
        }
        removed
    };
    drop(removed);

    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cached(scope: Id, last_used: Instant) -> CachedSession {
        let security = crate::SecurityPolicy::default();
        let http = super::super::http::shared_http_client(&security).unwrap();
        let client =
            McpClient::with_http_client("https://example.com/mcp", None, security, http).unwrap();

        CachedSession {
            key: SessionKey::new(
                scope,
                "https://example.com/mcp",
                None,
                &BTreeMap::new(),
                &crate::SecurityPolicy::default(),
            ),
            client: Arc::new(tokio::sync::Mutex::new(client)),
            last_used,
        }
    }

    #[test]
    fn the_reaper_drops_only_sessions_idle_for_the_whole_ttl() {
        let now = Instant::now();
        let stale_scope = Id::new();
        let fresh_scope = Id::new();
        let cache = Mutex::new(vec![
            cached(stale_scope, now),
            cached(fresh_scope, now + IDLE_SESSION_TTL / 2),
        ]);

        evict_expired_in(&cache, now + IDLE_SESSION_TTL);

        let remaining = cache.lock().unwrap();
        assert_eq!(remaining.len(), 1, "only the idle entry is dropped");
        assert_eq!(remaining[0].key.scope, fresh_scope);
        assert_ne!(remaining[0].key.scope, stale_scope);
    }

    #[test]
    fn forget_session_scope_drops_only_entries_for_the_ended_run() {
        let now = Instant::now();
        let ended = Id::new();
        let other = Id::new();
        let cache = Mutex::new(vec![
            cached(ended, now),
            cached(other, now),
            cached(ended, now),
        ]);

        forget_session_scope_in(&cache, ended);

        let remaining = cache.lock().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].key.scope, other);
    }
}
