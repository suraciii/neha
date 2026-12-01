//! The lifecycle of an MCP OAuth sign-in.
//!
//! A browser callback and a command line's loopback receiver admit the same
//! flow: under the sign-ins lock they spend its state and mark it executing,
//! then exchange the code without that lock. When the token returns, the
//! delivery that still owns the flow commits the credential and its record
//! event under the same lock. A replaced flow keeps its failure status and
//! discards its late token; the replacement starts pending on its own.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::record::{Author, Event, EventDraft, EventKind, McpScope};
use serde_json::json;

use crate::oauth::{OAuthClient, SignInPlan};
use crate::secrets::Secrets;
use crate::state::State;
use crate::store::Store;

/// How long a browser sign-in stays usable, in seconds.
///
/// The browser flow is a person's walk through an authorization server; ten
/// minutes covers it without leaving a state token acceptable for long.
pub(crate) const SIGN_IN_TTL: Duration = Duration::from_secs(600);

/// The fixed explanation a sign-in the person cancelled or the authority
/// refused reports.
pub(crate) const SIGN_IN_CANCELLED: &str = "the sign-in was cancelled or refused";

/// The fixed explanation a sign-in whose exchange did not finish reports.
pub(crate) const SIGN_IN_INCOMPLETE: &str = "the sign-in could not be completed";

/// The fixed explanation an unknown or expired sign-in reports.
pub(crate) const SIGN_IN_EXPIRED: &str = "the sign-in expired or is unknown";

/// The fixed explanation a browser sign-in a newer one replaced reports.
///
/// The Space keeps one pending browser flow per account: a second start
/// supersedes the first, whose callback then finds its state refused and whose
/// poll reads this sentence.
pub(crate) const SIGN_IN_REPLACED: &str = "a newer sign-in replaced this one";

/// The most browser sign-ins one Space keeps at once.
pub(crate) const MAX_PENDING_SIGN_INS: usize = 64;

/// A browser sign-in the Space is waiting on.
pub(crate) struct PendingSignIn {
    /// The account that started it, and the only account that may read it.
    pub account: Id,
    /// An existing server it attaches a credential to; `None` registers a new
    /// one when it finishes.
    pub server: Option<Id>,
    /// The name a new server takes.
    pub name: Option<String>,
    /// The address the sign-in speaks to.
    pub url: String,
    /// Where the credential belongs.
    pub scope: McpScope,
    /// The browser flow the OAuth client planned.
    pub plan: SignInPlan,
    /// The random value the initiating browser's cookie must return.
    pub nonce: String,
    /// Whether a command line owns the redirect instead of the browser
    /// callback.
    pub cli: bool,
    /// When the client asked for the sign-in.
    pub created_at: Instant,
    /// What the client polls.
    pub status: SignInStatus,
}

impl PendingSignIn {
    /// Spends the flow's state and admits its one token exchange.
    ///
    /// The caller holds the sign-ins lock, so a replay cannot observe the
    /// cleared state before the flow is marked executing. The returned plan
    /// is the copy the token endpoint uses outside that lock.
    pub(crate) fn begin_exchange(&mut self, sign_in: Id) -> PendingExchange {
        self.plan.state.clear();
        self.status = SignInStatus::Executing;
        PendingExchange {
            sign_in,
            account: self.account,
            server: self.server,
            name: self.name.clone(),
            url: self.url.clone(),
            scope: self.scope,
            plan: self.plan.clone(),
        }
    }
}

/// What became of a browser sign-in.
pub(crate) enum SignInStatus {
    /// The browser has not answered yet.
    Pending,
    /// A callback or command line finish admitted the flow and is exchanging
    /// its code; the sign-ins lock is not held while the token endpoint runs.
    Executing,
    /// The credential is in the Vault and the record holds the server.
    Finished {
        /// The connected server.
        server: Id,
    },
    /// The sign-in did not finish.
    Failed {
        /// A fixed explanation the client may show.
        reason: String,
    },
}

/// What became of a token an admitted exchange returned.
pub(crate) enum SignInCommit {
    /// The credential and its event are the Space's; the flow is finished.
    Committed {
        /// The events to broadcast to open clients.
        events: Vec<Event>,
    },
    /// The commit itself failed: the flow reads one fixed sentence.
    Failed {
        /// A fixed explanation the caller may show.
        reason: String,
    },
    /// This delivery no longer owns the flow: a newer start replaced it, it
    /// expired, or it was dropped. The token is discarded.
    Discarded,
}

/// Commits one admitted exchange and records its outcome, under the sign-ins
/// lock.
///
/// The lock is held across the admission re-check, the Vault write, and the
/// record append, so a newer start cannot replace the flow between the check
/// and the write. The order is `signins` then `library` (the commit takes the
/// library lock itself) then `state`; `mcp_sign_in_start` takes `signin_start`
/// then `signins` and never the library, so nothing takes these locks in the
/// opposite order.
pub(crate) async fn commit_executing_sign_in(
    signins: &tokio::sync::Mutex<HashMap<Id, PendingSignIn>>,
    pending: &PendingExchange,
    token: &str,
    writes: SignInWrites<'_>,
) -> SignInCommit {
    let mut signins = signins.lock().await;
    sweep_sign_ins(&mut signins);
    // Only the delivery that marked the flow executing owns its token. A
    // replacement writes a terminal status under this same lock, so it is
    // read here: nothing the replacement wrote is overwritten.
    let owns = matches!(
        signins.get(&pending.sign_in).map(|pending| &pending.status),
        Some(SignInStatus::Executing)
    );
    if !owns {
        return SignInCommit::Discarded;
    }
    match complete_sign_in(writes, pending, token).await {
        Ok((server, events)) => {
            if let Some(pending) = signins.get_mut(&pending.sign_in) {
                pending.status = SignInStatus::Finished { server };
            }
            SignInCommit::Committed { events }
        }
        Err(reason) => {
            if let Some(pending) = signins.get_mut(&pending.sign_in) {
                pending.plan.state.clear();
                pending.status = SignInStatus::Failed {
                    reason: SIGN_IN_INCOMPLETE.to_owned(),
                };
            }
            SignInCommit::Failed { reason }
        }
    }
}

/// Marks an admitted flow failed after its exchange produced no credential,
/// unless a newer start already wrote a terminal status.
///
/// Returns whether this delivery still owned the flow. A browser callback uses
/// the answer to keep a replaced flow's request from clearing the binding
/// cookie a newer flow may now hold.
pub(crate) async fn fail_executing_sign_in(
    signins: &tokio::sync::Mutex<HashMap<Id, PendingSignIn>>,
    sign_in: Id,
) -> bool {
    let mut signins = signins.lock().await;
    let Some(pending) = signins.get_mut(&sign_in) else {
        return false;
    };
    if !matches!(pending.status, SignInStatus::Executing) {
        return false;
    }
    pending.plan.state.clear();
    pending.status = SignInStatus::Failed {
        reason: SIGN_IN_INCOMPLETE.to_owned(),
    };
    true
}

/// Drops sign-ins a reader no longer needs and fails one that expired while
/// still waiting.
///
/// The TTL is measured from [`PendingSignIn::created_at`]. A finished or
/// failed sign-in is kept only until that same deadline so its client can poll
/// the answer, then dropped. A pending or executing one that reaches the TTL
/// is reported as failed: its state token is no longer accepted, and an
/// exchange that is in flight discards its token when it returns. A pending
/// flow keeps its state token, so its age is what a late delivery reads first;
/// the next sweep can drop it.
pub(crate) fn sweep_sign_ins(signins: &mut HashMap<Id, PendingSignIn>) {
    let now = Instant::now();
    signins.retain(|_, pending| {
        if now.duration_since(pending.created_at) < SIGN_IN_TTL {
            return true;
        }
        match &mut pending.status {
            SignInStatus::Pending | SignInStatus::Executing => {
                pending.status = SignInStatus::Failed {
                    reason: SIGN_IN_EXPIRED.to_owned(),
                };
                true
            }
            SignInStatus::Finished { .. } | SignInStatus::Failed { .. } => false,
        }
    });
}

/// Records the events a finished MCP sign-in writes.
///
/// A sign-in is not a client command: it has no recorded answer to replay, so
/// it appends under a fresh id and keeps nothing. The caller broadcasts the
/// returned events to the open clients.
pub(crate) async fn record_sign_in(
    store: &Store,
    state: &Mutex<State>,
    drafts: Vec<EventDraft>,
) -> Result<Vec<Event>, super::ApiError> {
    let appended = super::append(
        store,
        state,
        Id::new(),
        "mcp-sign-in".to_owned(),
        drafts,
        None,
        None,
    )
    .await?;
    if appended.existing {
        return Err(super::ApiError::internal("a sign-in command id was reused"));
    }

    Ok(appended.events)
}

/// The event a finished sign-in writes for an existing server.
///
/// `scope` describes the credential change for visibility only: a personal
/// credential's change carries [`McpScope::User`] even when it attaches to a
/// Space server, so the stream never broadcasts who attached it; a Space
/// credential's change carries the Space server's scope. The projection's
/// `McpServerUpdated` arm ignores this field, so it cannot change the server's
/// own scope or user.
pub(crate) fn mcp_sign_in_updated(server: Id, by: Id, scope: neha::record::McpScope) -> EventDraft {
    EventDraft::new(
        EventKind::McpServerUpdated,
        Author::User(by),
        json!({
            "server": server,
            "url": null,
            "credential": true,
            "by": by,
            "scope": scope,
        }),
    )
}

/// The event a finished sign-in writes for a new server.
pub(crate) fn mcp_sign_in_added(
    server: Id,
    name: &str,
    url: &str,
    scope: neha::record::McpScope,
    user: Option<Id>,
    by: Id,
) -> EventDraft {
    EventDraft::new(
        EventKind::McpServerAdded,
        Author::User(by),
        json!({
            "server": server,
            "name": name,
            "url": url,
            "scope": scope,
            "user": user,
            "by": by,
            "plugin": null,
            "headers": {},
        }),
    )
}

/// What an admitted sign-in leaves for the token exchange: the server it
/// connects and the plan whose verifier the exchange needs.
///
/// The flow is marked executing while the token request runs outside the
/// sign-ins lock; the caller commits through [`commit_executing_sign_in`] when
/// it returns.
pub(crate) struct PendingExchange {
    /// The sign-in the plan belongs to.
    pub sign_in: Id,
    /// The account that started it.
    pub account: Id,
    /// An existing server it attaches a credential to; `None` registers a new
    /// one when it finishes.
    pub server: Option<Id>,
    /// The name a new server takes.
    pub name: Option<String>,
    /// The address the sign-in speaks to.
    pub url: String,
    /// Where the credential belongs.
    pub scope: neha::record::McpScope,
    /// The browser flow the OAuth client planned.
    pub plan: crate::oauth::SignInPlan,
}

/// The record, projection, Vault, and library lock a finished sign-in writes.
pub(crate) struct SignInWrites<'a> {
    /// The record.
    pub store: &'a Store,
    /// The in-process projection.
    pub state: &'a Mutex<State>,
    /// The Vault.
    pub secrets: &'a Secrets,
    /// Serializes library changes.
    pub library: &'a tokio::sync::Mutex<()>,
}

/// Records what a finished sign-in changed: the Vault credential and the
/// record event the open clients refresh from.
///
/// The credential is stored before the append and put back when the record
/// refuses it, the order `mcp_add` uses for the same decision. The returned
/// events are the record's; the caller broadcasts them.
pub(crate) async fn complete_sign_in(
    writes: SignInWrites<'_>,
    pending: &PendingExchange,
    token: &str,
) -> Result<(Id, Vec<Event>), String> {
    // A connection changes what the Space holds, so it takes the same lock a
    // library change takes: the checks below and the append are one decision.
    let _library = writes.library.lock().await;
    let (server_id, user, scope) = match pending.server {
        Some(existing) => {
            let found = writes
                .state
                .lock()
                .ok()
                .and_then(|state| state.mcp(existing).cloned());
            let Some(found) = found else {
                return Err("the MCP server is no longer connected".to_owned());
            };
            let user = match pending.scope {
                neha::record::McpScope::Space if found.scope != neha::record::McpScope::Space => {
                    return Err("the Space does not hold this MCP server".to_owned());
                }
                neha::record::McpScope::Space => None,
                neha::record::McpScope::User if found.scope == neha::record::McpScope::User => {
                    if found.user != Some(pending.account) {
                        return Err("the MCP server belongs to another User".to_owned());
                    }
                    Some(pending.account)
                }
                neha::record::McpScope::User => Some(pending.account),
            };
            // The event's scope describes the credential change, not the
            // server: a personal credential's change (`user` is this account)
            // is the member's own even on a Space server, and only a Space
            // credential's change is every member's.
            let event_scope = if user.is_some() {
                neha::record::McpScope::User
            } else {
                found.scope
            };
            (existing, user, event_scope)
        }
        None => {
            let Some(name) = pending.name.as_deref() else {
                return Err("the sign-in named no MCP server".to_owned());
            };
            {
                let state = writes
                    .state
                    .lock()
                    .map_err(|_| "the Space cannot read its state".to_owned())?;
                if state.mcp_named(name).is_some() {
                    return Err("the Space already holds an MCP server under this name".to_owned());
                }
                if state.mcps.len() >= crate::state::MAX_MCP_SERVERS {
                    return Err(format!(
                        "a Space connects at most {} MCP servers",
                        crate::state::MAX_MCP_SERVERS
                    ));
                }
            }
            let user = match pending.scope {
                neha::record::McpScope::Space => None,
                neha::record::McpScope::User => Some(pending.account),
            };
            (Id::new(), user, pending.scope)
        }
    };
    let previous = match pending.server {
        Some(_) => writes
            .secrets
            .mcp_credential(server_id, user)
            .map_err(|_| "the Space cannot read the credential".to_owned())?,
        None => None,
    };
    writes
        .secrets
        .store_mcp_credential(server_id, user, token)
        .map_err(|_| "the Space cannot store the credential".to_owned())?;
    let Some(draft) = (match pending.server {
        Some(_) => Some(mcp_sign_in_updated(server_id, pending.account, scope)),
        None => pending.name.as_deref().map(|name| {
            mcp_sign_in_added(server_id, name, &pending.url, scope, user, pending.account)
        }),
    }) else {
        return Err("the sign-in named no MCP server".to_owned());
    };
    match record_sign_in(writes.store, writes.state, vec![draft]).await {
        Ok(events) => Ok((server_id, events)),
        Err(_) => {
            // The record did not change, so the credential this sign-in stored
            // is not the Space's to keep.
            match (pending.server, &previous) {
                (Some(_), Some(previous)) => {
                    let _ = writes
                        .secrets
                        .store_mcp_credential(server_id, user, previous);
                }
                (Some(_), None) => writes.secrets.discard_mcp_credential(server_id, user),
                (None, _) => {
                    let _ = writes.secrets.discard_mcp_server(server_id);
                }
            }
            Err("the Space cannot record the connection".to_owned())
        }
    }
}

/// The token endpoint produced no credential, and the flow may already have
/// been replaced.
pub(crate) struct ExchangeFailure {
    /// Whether this delivery still owned the flow when the exchange failed.
    /// A browser uses it to decide whether clearing its binding cookie is
    /// still safe.
    pub owned: bool,
}

/// Exchanges an admitted flow's code and commits the credential it returns.
///
/// The token request runs outside the sign-ins lock. A failed exchange marks
/// the flow failed only when this delivery still owns it; a successful token
/// is committed under that same lock, so a replacement written while the
/// request was in flight discards it.
pub(crate) async fn exchange_and_commit(
    oauth: &OAuthClient,
    signins: &tokio::sync::Mutex<HashMap<Id, PendingSignIn>>,
    pending: &PendingExchange,
    code: &str,
    writes: SignInWrites<'_>,
) -> Result<SignInCommit, ExchangeFailure> {
    let token = match oauth.finish(&pending.plan, code).await {
        Ok(token) => token,
        Err(_) => {
            let owned = fail_executing_sign_in(signins, pending.sign_in).await;
            return Err(ExchangeFailure { owned });
        }
    };
    if !neha::record::McpServerAdded::valid_credential(&token) {
        let owned = fail_executing_sign_in(signins, pending.sign_in).await;
        return Err(ExchangeFailure { owned });
    }
    Ok(commit_executing_sign_in(signins, pending, &token, writes).await)
}
