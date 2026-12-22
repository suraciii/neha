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
    let key = SessionKey::new(scope, url, credential, headers, &security);
    let now = Instant::now();
    {
        let mut sessions = sessions().lock().unwrap_or_else(|error| error.into_inner());
        sessions
            .retain(|session| now.saturating_duration_since(session.last_used) < IDLE_SESSION_TTL);
        if let Some(cached) = sessions.iter_mut().find(|cached| cached.key == key) {
            cached.last_used = now;
            return Ok(Arc::clone(&cached.client));
        }
        sessions.retain(|cached| !cached.key.same_server(&key));
    }
    // Build outside the cache lock: the first client for a policy loads the
    // process TLS pool.
    let http = super::http::shared_http_client(&security)?;
    let client =
        McpClient::with_http_client(url, credential, security, http)?.with_headers(headers);
    let client = Arc::new(tokio::sync::Mutex::new(client));
    let mut sessions = sessions().lock().unwrap_or_else(|error| error.into_inner());
    // Another call may have cached the same identity while the lock was free.
    if let Some(cached) = sessions.iter_mut().find(|cached| cached.key == key) {
        cached.last_used = now;
        return Ok(Arc::clone(&cached.client));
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
        sessions.swap_remove(oldest);
    }

    Ok(client)
}
