//! The lifecycle of an MCP OAuth sign-in.
//!
//! A browser callback and a command line's loopback receiver admit the same
//! flow: under the sign-ins lock they spend its state and mark it executing,
//! then exchange the code without that lock. When the token returns, the
//! delivery that still owns the flow commits the credential and its record
//! event under the same lock. A replaced flow keeps its failure status and
//! discards its late token; the replacement starts pending on its own.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::record::{Author, Event, EventDraft, EventKind, McpScope};
use neha::surface::McpSignInStart;
use rand::Rng as _;
use serde_json::{Value, json};
use subtle::ConstantTimeEq as _;

use crate::commands::remote_mcp_url::check_mcp_allowed_domain;
use crate::oauth::{OAuthClient, OAuthClientChoice, OAuthTokenResponse, SignInPlan};
use crate::secrets::{OAuthCredential, Secrets, StoredMcpCredential};
use neha_record_sql::store::{ProjectedStore, SecretWrite};
use neha_space_api::endpoints as ep;
use neha_space_api::responses::{McpSignInStartResult, McpSignInState, McpSignInStatusResult};

use super::{
    Account, ApiError, McpEnv, Outcome, json_error, mcp_reader_reachable, replay_owned, store_error,
};

/// How long a browser sign-in stays usable, in seconds.
///
/// The browser flow is a person's walk through an authorization server; ten
/// minutes covers it without leaving a state token acceptable for long.
pub(crate) const SIGN_IN_TTL: Duration = Duration::from_secs(600);

/// How long a browser flow's bind ticket stays usable, in seconds.
///
/// The ticket lets a browser without the Space session cookie bind the flow:
/// the Desktop shell's external browser and the Android app's Custom Tabs
/// open the first-party bind URL from another cookie jar. It is short-lived
/// so a copied bind URL is only useful briefly, and the bind route spends it
/// on the first successful bind.
pub(crate) const BIND_TICKET_TTL: Duration = Duration::from_secs(120);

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

/// The browser callback base path under the Space's origin.
///
/// The OAuth client appends `/{issuer_key}/callback` to this base, and the
/// Client ID Metadata Document this Space serves names the same callback, so
/// the sign-in plan and the metadata document share one path.
pub(crate) const SIGN_IN_CALLBACK_PATH: &str = ep::MCP_SIGNIN;

/// A browser sign-in the Space is waiting on.
pub(crate) struct PendingSignIn {
    /// The command that started the flow.
    ///
    /// A repeat of that command in this process finds its flow here and
    /// repeats the original answer. The id lives only in memory, so a repeat
    /// served by another process finds no flow and answers a recoverable
    /// conflict instead of a dead sign-in.
    pub command: Id,
    /// The account that started it, and the only account that may read it.
    pub account: Id,
    /// An existing server it attaches a credential to; `None` registers a new
    /// one when it finishes.
    pub server: Option<Id>,
    /// The name a new server takes.
    pub name: Option<String>,
    /// The address the sign-in speaks to.
    pub url: String,
    /// The first-party bind URL the start command answered with.
    pub bind_url: String,
    /// The one-time ticket the bind URL carries for a browser flow.
    ///
    /// A browser without the Space session cookie proves it may bind this
    /// flow with the ticket. It is spent by the first successful bind and
    /// expires after [`BIND_TICKET_TTL`]. A command line flow owns no browser
    /// binding and carries none.
    pub bind_ticket: Option<BindTicket>,
    /// Whether the browser that bound this flow asked its callback page to
    /// return to the Neha Android app.
    ///
    /// Android's Custom Tabs handoff names the app on the bind URL; the
    /// finished page then offers and tries the fixed zero-secret
    /// `neha://auth-done` deep link. It is a presentation hint only and never
    /// changes a validation.
    pub app_return: bool,
    /// The browser origin that started the flow.
    ///
    /// A Space may serve more than one origin. The binding nonce is stored
    /// under the origin that started the flow, and both browser routes check
    /// this origin, so a request on another origin neither binds the flow nor
    /// completes it.
    pub origin: String,
    /// Where the credential belongs.
    pub scope: McpScope,
    /// The browser flow the OAuth client planned.
    pub plan: SignInPlan,
    /// Whether a command line owns the redirect instead of the browser
    /// callback.
    pub cli: bool,
    /// When the client asked for the sign-in.
    pub created_at: Instant,
    /// What the client polls.
    pub status: SignInStatus,
}

/// A browser flow's one-time bind ticket.
pub(crate) struct BindTicket {
    /// The random value the bind URL carries: 32 random bytes, base64url
    /// without padding (43 characters).
    pub(crate) value: String,
    /// When the start issued it.
    pub(crate) issued_at: Instant,
}

impl PendingSignIn {
    /// Whether `candidate` is this flow's unspent, unexpired bind ticket.
    ///
    /// The comparison is constant time so a refusal does not reveal the
    /// stored ticket byte by byte. A command line flow has no ticket.
    pub(crate) fn bind_ticket_matches(&self, candidate: Option<&str>) -> bool {
        let Some(candidate) = candidate.filter(|value| !value.is_empty()) else {
            return false;
        };
        let Some(ticket) = self.bind_ticket.as_ref() else {
            return false;
        };
        if ticket.issued_at.elapsed() >= BIND_TICKET_TTL {
            return false;
        }
        bool::from(ticket.value.as_bytes().ct_eq(candidate.as_bytes()))
    }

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
            app_return: self.app_return,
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
    response: &OAuthTokenResponse,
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
    match complete_sign_in(writes, pending, response).await {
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

/// Records the events and sealed credential a finished MCP sign-in writes.
///
/// A sign-in is not a client command: it has no recorded answer to replay, so
/// it appends under a fresh id and keeps nothing. The store publishes the
/// returned events to the open clients when the append commits.
pub(crate) async fn record_sign_in(
    store: &ProjectedStore,
    drafts: Vec<EventDraft>,
    secret_writes: Vec<SecretWrite>,
) -> Result<Vec<Event>, super::ApiError> {
    let appended = super::append_request(
        store,
        neha_record_sql::store::AppendRequest::new(Id::new(), "mcp-sign-in".to_owned(), drafts)
            .with_secret_writes(secret_writes),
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
    /// Whether the finished callback page returns to the Neha Android app.
    pub app_return: bool,
}

/// The record, projection, Vault, and library lock a finished sign-in writes.
pub(crate) struct SignInWrites<'a> {
    /// The record.
    pub store: &'a ProjectedStore,
    /// The in-process projection.
    pub state: neha_record::state::StateRef<'a>,
    /// The Vault.
    pub secrets: &'a Secrets,
    /// The command-plane locks the finished sign-in writes under.
    pub locks: &'a crate::commands::Locks,
    /// Successful MCP tool listings invalidated by the finished credential.
    pub mcp_tools: &'a crate::commands::mcp_discovery::McpToolsCache,
    /// The Space configuration a sign-in completion falls back to when no
    /// Deployment seam is installed.
    pub config: &'a crate::config::SpaceConfig,
    /// The Control Plane's Deployment plugin settings seam, when one is
    /// installed. A finished sign-in reads it again to enforce the policy that
    /// was in force at start.
    pub deployment_plugins: Option<&'a std::sync::Arc<dyn crate::seam::DeploymentPlugins>>,
}

/// Records what a finished sign-in changed: the Vault credential and the
/// record event the open clients refresh from.
///
/// The credential is stored before the append and put back when the record
/// refuses it, the order `mcp_add` uses for the same decision. The returned
/// events are the record's; the store publishes them when the append commits.
pub(crate) async fn complete_sign_in(
    writes: SignInWrites<'_>,
    pending: &PendingExchange,
    response: &OAuthTokenResponse,
) -> Result<(Id, Vec<Event>), String> {
    // A connection changes what the Space holds, so it takes the same lock a
    // library change takes: the checks below and the append are one decision.
    let _library = writes.locks.library().await;
    let (server_id, user, scope) = match pending.server {
        Some(existing) => {
            let found = writes
                .state
                .read()
                .ok()
                .and_then(|state| state.mcp(existing).cloned());
            let Some(found) = found else {
                return Err("the MCP server is no longer connected".to_owned());
            };
            // A personal sign-in planned against a Space, Deployment, or
            // dynamically registered client must not land after the member
            // configured their own override in the meantime.
            if pending.scope == neha::record::McpScope::User
                && pending
                    .plan
                    .space_client
                    .as_ref()
                    .map(|client| client.source)
                    != Some(crate::secrets::OAuthClientSource::User)
                && found.user_oauth_clients.contains_key(&pending.account)
            {
                return Err("the MCP server's OAuth client changed while signing in".to_owned());
            }
            if let Some(snapshot) = &pending.plan.space_client {
                let view = match snapshot.source {
                    crate::secrets::OAuthClientSource::User => {
                        found.user_oauth_clients.get(&pending.account)
                    }
                    _ => found.oauth_client.as_ref(),
                };
                let unchanged = view.is_some_and(|view| {
                    view.generation == snapshot.generation
                        && view.client_id == snapshot.client_id
                        && view.auth_method == snapshot.auth_method
                        && view.scopes == snapshot.scopes
                        && view.has_secret == snapshot.has_secret
                });
                if !unchanged {
                    return Err("the MCP server's OAuth client changed while signing in".to_owned());
                }
                if snapshot.has_secret {
                    let slot = match snapshot.source {
                        crate::secrets::OAuthClientSource::User => Some(pending.account),
                        _ => None,
                    };
                    let identity = writes
                        .secrets
                        .mcp_oauth_client_secret(existing, slot)
                        .await
                        .map_err(|_| "the Space cannot read the OAuth client secret".to_owned())?;
                    let matches = identity.is_some_and(|client| {
                        client.client_id == snapshot.client_id
                            && client.auth_method == snapshot.auth_method
                    });
                    if !matches {
                        return Err(
                            "the MCP server's OAuth client changed while signing in".to_owned()
                        );
                    }
                }
            }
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
            // A new server enters the record only when its sign-in finishes,
            // and a Deployment that forbids custom MCP URLs forbids that entry
            // as much as it forbids `mcp add`. Ask again now: the policy may
            // have changed while the person was signing in.
            let deployment =
                crate::seam::deployment_plugin_snapshot(writes.deployment_plugins, writes.config)
                    .await
                    .map_err(|_| "the Deployment's plugin settings cannot be read".to_owned())?;
            if !deployment.plugins.allow_custom_mcp_urls {
                return Err("this Deployment does not allow adding a custom MCP URL".to_owned());
            }
            if !crate::config::mcp_url_matches_allowed_domains(
                &pending.url,
                &deployment.allowed_mcp_domains,
            ) {
                return Err(
                    "this Deployment does not allow connecting to that MCP server domain"
                        .to_owned(),
                );
            }
            let Some(name) = pending.name.as_deref() else {
                return Err("the sign-in named no MCP server".to_owned());
            };
            {
                let state = writes
                    .state
                    .read()
                    .map_err(|_| "the Space cannot read its state".to_owned())?;
                if state.mcp_named(name).is_some() {
                    return Err("the Space already holds an MCP server under this name".to_owned());
                }
                if state.mcps.len() >= neha_record::state::MAX_MCP_SERVERS {
                    return Err(format!(
                        "a Space connects at most {} MCP servers",
                        neha_record::state::MAX_MCP_SERVERS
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
    // The envelope carries everything a later refresh needs, so a stale access
    // token is renewed without rediscovering the authorization server. A
    // lifetime the server did not name stays unknown: the token is then
    // refreshed only after it is refused.
    let expires_at = response.expires_in.map(|seconds| {
        (neha_net::auth_state::unix_micros_now() / 1_000_000).saturating_add(seconds)
    });
    let credential = StoredMcpCredential::OAuth(OAuthCredential {
        v: 1,
        authorization: Id::new(),
        client_source: pending.plan.client_source,
        access_token: response.access_token.clone(),
        refresh_token: response.refresh_token.clone(),
        expires_at,
        token_endpoint: pending.plan.token_endpoint.to_string(),
        client_id: pending.plan.client_id.clone(),
        resource: pending.plan.resource.clone(),
        send_resource: pending.plan.send_resource,
        scope: response
            .scope
            .clone()
            .or_else(|| pending.plan.scope.clone()),
        auth_method: pending.plan.auth_method,
        refresh_failed: false,
    });
    let secret_writes = writes
        .secrets
        .seal_oauth_mcp_credential_writes(server_id, user, &credential)
        .map_err(|_| "the Space cannot store the credential".to_owned())?;
    let Some(draft) = (match pending.server {
        Some(_) => Some(mcp_sign_in_updated(server_id, pending.account, scope)),
        None => pending.name.as_deref().map(|name| {
            mcp_sign_in_added(server_id, name, &pending.url, scope, user, pending.account)
        }),
    }) else {
        return Err("the sign-in named no MCP server".to_owned());
    };
    match record_sign_in(writes.store, vec![draft], secret_writes).await {
        Ok(events) => {
            writes.mcp_tools.invalidate();
            Ok((server_id, events))
        }
        Err(_) => Err("the Space cannot record the connection".to_owned()),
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
    let response = match oauth.finish(&pending.plan, code).await {
        Ok(response) => response,
        Err(_) => {
            let owned = fail_executing_sign_in(signins, pending.sign_in).await;
            return Err(ExchangeFailure { owned });
        }
    };
    // The access token is stored inside the envelope, so it must still be one a
    // record may hold: a token a text search could not scrub is refused before
    // anything is written.
    if !neha::record::McpServerAdded::valid_credential(&response.access_token) {
        let owned = fail_executing_sign_in(signins, pending.sign_in).await;
        return Err(ExchangeFailure { owned });
    }
    Ok(commit_executing_sign_in(signins, pending, &response, writes).await)
}

/// Starts a browser sign-in for an MCP server.
///
/// The command resolves where the sign-in's credential belongs and plans the
/// browser flow. The answer names a first-party URL the browser opens; the
/// bind route there starts the flow, and the callback route finishes it. A
/// command line may name a loopback redirect of its own instead, in which
/// case [`neha::surface::CommandCall::McpSignInFinish`] finishes the flow. The plan lives in
/// memory, so a Space restart drops every sign-in.
///
/// The command's result is recorded only as a durable ownership marker: the
/// sign-in id and bind URL are process memory, so they must not become a
/// cross-Pod-replayable answer that names a flow another process cannot finish.
/// A repeat of the command that reaches the process still holding the flow is
/// answered with the identical sign-in; a repeat served by another process
/// (or after a restart) is refused with a recoverable Conflict that tells the
/// client to start again. Cross-Pod replay of a sign-in start is deliberately
/// unsupported: the flow's plan, nonce, and pending status exist in one process
/// only.
pub(super) async fn mcp_sign_in_start(
    context: &McpEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: McpSignInStart,
) -> Result<Outcome, ApiError> {
    // Two deliveries of one command can run at once on different sockets. The
    // first one plans discovery, registration, and the pending flow; the
    // second waits here, then finds the recorded answer instead of planning a
    // second flow and a second external registration. This is the sign-in
    // start's own lock, not the library's: it is held across discovery, but a
    // sign-in that finishes later takes the library lock only after the
    // network step.
    let _start = context.core.locks.signin_start().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return sign_in_start_replay(context, account, command_id, outcome).await;
    }
    // One Deployment snapshot decides the custom-URL policy and the OAuth
    // client this sign-in uses, read before any outbound request.
    let deployment = context.plugins.snapshot(context.core.config).await?;
    let McpSignInStart {
        server,
        name,
        url,
        scope,
        redirect_uri,
    } = arguments;
    // An existing server keeps the name and address the Space connected, and
    // takes the caller's own credential unless the Admin asks for the Space's.
    // A new server is named and addressed here and enters the record only when
    // its sign-in finishes.
    let (target, name, url, scope, headers, configured) = match server {
        Some(server) => {
            if name.is_some() || url.is_some() {
                return Err(ApiError::invalid_argument(
                    "an existing MCP server keeps the name and address the Space connected",
                ));
            }
            let existing = {
                let state = context
                    .core
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                state.mcp(server).cloned()
            };
            let Some(existing) = existing else {
                return Err(ApiError::not_found("no such MCP server"));
            };
            let scope = match scope {
                Some(neha::record::McpScope::Space) => {
                    // The Space's credential belongs to the Admin, and only a
                    // server the Space connected has one.
                    if !account.is_admin || existing.scope != neha::record::McpScope::Space {
                        return Err(ApiError::forbidden(
                            "only the Admin connects an MCP server for the Space, and only the \
                             Space's own server holds its credential",
                        ));
                    }
                    neha::record::McpScope::Space
                }
                Some(neha::record::McpScope::User) | None => {
                    if existing.scope == neha::record::McpScope::User
                        && existing.user != Some(account.id)
                    {
                        return Err(ApiError::forbidden(
                            "only the User who connected an MCP server signs in to it",
                        ));
                    }
                    neha::record::McpScope::User
                }
            };
            let Some(url) = existing.url else {
                return Err(ApiError::invalid_argument(crate::mcp::STDIO_REFUSAL));
            };
            // A personal sign-in uses the member's own override first, then the
            // server's configured client. A Space shared sign-in skips every
            // member's override and uses only the server's configured client.
            let configured = if scope == neha::record::McpScope::User {
                existing
                    .user_oauth_clients
                    .get(&account.id)
                    .cloned()
                    .map(|client| (client, crate::secrets::OAuthClientSource::User))
            } else {
                None
            }
            .or_else(|| {
                existing
                    .oauth_client
                    .clone()
                    .map(|client| (client, crate::secrets::OAuthClientSource::Space))
            });
            (Some(server), None, url, scope, existing.headers, configured)
        }
        None => {
            // A new server enters the record only when its sign-in finishes,
            // and a Deployment that forbids custom MCP URLs forbids that entry
            // as much as it forbids `mcp add`.
            if !deployment.plugins.allow_custom_mcp_urls {
                return Err(ApiError::forbidden(
                    "this Deployment does not allow adding a custom MCP URL",
                ));
            }
            let (Some(name), Some(url)) = (name, url) else {
                return Err(ApiError::invalid_argument(
                    "a new MCP server needs a name and an address",
                ));
            };
            let name = name.trim().to_owned();
            if !neha::record::McpServerAdded::valid_name(&name) {
                return Err(ApiError::invalid_argument(format!(
                    "an MCP server name is 1 to {} letters, digits, or hyphens",
                    neha::record::MAX_MCP_NAME_BYTES
                )));
            }
            let url = url.trim().to_owned();
            if !neha::record::McpServerAdded::valid_url(&url) {
                return Err(ApiError::invalid_argument(
                    "an MCP server's address is https, or http on the Space's own loopback",
                ));
            }
            check_mcp_allowed_domain(&deployment.allowed_mcp_domains, &url)?;
            // The address a sign-in discovers from is where the server
            // answers; a query a caller wrote may carry a credential.
            if url.contains('?') {
                return Err(ApiError::invalid_argument(
                    "an MCP server's address carries no user information, query string, or \
                     fragment",
                ));
            }
            let scope = match scope {
                Some(neha::record::McpScope::Space) => {
                    if !account.is_admin {
                        return Err(ApiError::forbidden(
                            "only the Admin connects an MCP server for the Space",
                        ));
                    }
                    neha::record::McpScope::Space
                }
                Some(neha::record::McpScope::User) => neha::record::McpScope::User,
                None if account.is_admin => neha::record::McpScope::Space,
                None => neha::record::McpScope::User,
            };
            {
                let state = context
                    .core
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                if state.mcp_named(&name).is_some() {
                    return Err(ApiError::invalid_argument(
                        "the Space already holds an MCP server under this name",
                    ));
                }
                if state.mcps.len() >= neha_record::state::MAX_MCP_SERVERS {
                    return Err(ApiError::invalid_argument(format!(
                        "a Space connects at most {} MCP servers",
                        neha_record::state::MAX_MCP_SERVERS
                    )));
                }
            }
            (
                None,
                Some(name),
                url,
                scope,
                std::collections::BTreeMap::new(),
                None,
            )
        }
    };
    // A command line owns its loopback receiver, so it names the redirect base
    // the browser returns to and finishes the flow itself. Every other flow
    // comes back to the Space's own origin, the one a first-party cookie and
    // the Host guard name. The OAuth client appends the discovered issuer's
    // key and `/callback` to the base, so one base serves several issuers
    // without letting one issuer's response reach another's flow.
    let (redirect_base, cli) = match redirect_uri {
        Some(redirect) => {
            let redirect = redirect.trim().to_owned();
            let Some(base) = loopback_redirect_base(&redirect) else {
                return Err(ApiError::invalid_argument(
                    "a command line sign-in's redirect is http on a loopback address with a port",
                ));
            };
            (base, true)
        }
        None => (
            format!(
                "{}{SIGN_IN_CALLBACK_PATH}",
                context.browser_origin.trim_end_matches('/')
            ),
            false,
        ),
    };
    let choice = sign_in_client_with(
        context,
        &deployment.oauth_clients,
        target,
        &url,
        configured
            .as_ref()
            .map(|(client, source)| (client, *source)),
        Some(account.id),
        (!cli).then(|| client_metadata_origin(context)).flatten(),
    )
    .await?;
    let plan = context
        .secrets
        .oauth
        .begin(&url, &redirect_base, &headers, &choice)
        .await
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    // The browser opens a first-party URL on the Space's origin, so the nonce
    // cookie set there is the initiating browser's: a completion forwarded to
    // another browser carries no cookie and is refused. A command line flow
    // binds the same way, but its browser need not hold a Space session: the
    // command that started it is the authenticated initiator.
    let sign_in = Id::new();
    let bind_ticket = (!cli).then(|| BindTicket {
        value: random_nonce(),
        issued_at: Instant::now(),
    });
    let bind_url = match bind_ticket.as_ref() {
        Some(ticket) => format!(
            "{}{}?sign_in={sign_in}&ticket={}",
            context.browser_origin.trim_end_matches('/'),
            ep::MCP_SIGNIN_BIND,
            ticket.value
        ),
        None => format!(
            "{}{}?sign_in={sign_in}",
            context.browser_origin.trim_end_matches('/'),
            ep::MCP_SIGNIN_BIND
        ),
    };
    let nonce = random_nonce();
    if let Err(error) = context
        .secrets
        .oauth
        .remember_nonce(context.browser_origin, sign_in, &nonce, SIGN_IN_TTL)
        .await
    {
        return Err(ApiError::internal(format!(
            "the sign-in browser binding could not be stored: {error}"
        )));
    }
    {
        let mut signins = context.secrets.signins.lock().await;
        sweep_sign_ins(&mut signins);
        // One account has one active browser sign-in at a time: a second
        // browser flow would otherwise leave the user unsure which consent
        // window is which, and both flows could race for the same credential.
        // The bind route names each flow's nonce cookie after the flow, so a
        // stale response can no longer disturb the newer binding; keeping a
        // single active flow is the UI rule, not a cookie constraint. A new
        // browser flow replaces every browser flow of its account that is
        // still pending or exchanging, whose callback is then refused and
        // whose poll reads one fixed sentence. An exchanging flow's token is
        // discarded when its exchange returns: its delivery finds the
        // replacement's terminal status under the sign-ins lock and commits
        // nothing. A command line flow owns its own loopback receiver and
        // never shares that cookie, so it replaces nothing.
        if !cli {
            for pending in signins.values_mut() {
                if !pending.cli
                    && pending.account == account.id
                    && matches!(
                        pending.status,
                        SignInStatus::Pending | SignInStatus::Executing
                    )
                {
                    pending.plan.state.clear();
                    pending.bind_ticket = None;
                    pending.status = SignInStatus::Failed {
                        reason: SIGN_IN_REPLACED.to_owned(),
                    };
                }
            }
        }
        // Keep the Space's memory bounded. A sign-in past the limit is
        // dropped: its client then reads a failed sign-in and its callback
        // refuses the state.
        while signins.len() >= MAX_PENDING_SIGN_INS {
            let Some(oldest) = signins
                .iter()
                .min_by_key(|(_, pending)| pending.created_at)
                .map(|(sign_in, _)| *sign_in)
            else {
                break;
            };
            signins.remove(&oldest);
        }
        signins.insert(
            sign_in,
            PendingSignIn {
                command: command_id,
                account: account.id,
                server: target,
                name,
                url,
                bind_url: bind_url.clone(),
                bind_ticket,
                app_return: false,
                origin: context.browser_origin.to_owned(),
                scope,
                plan,
                cli,
                created_at: Instant::now(),
                status: SignInStatus::Pending,
            },
        );
    }
    // Record the durable marker before returning, so a redelivery can prove it
    // owns the command and is answered from the flow this process still holds.
    // The marker deliberately carries no sign-in id or bind URL: those name a
    // flow that lives in this process's memory, and another process must not
    // hand them out. The receipt's actor is what `replay_owned` authorizes a
    // replay through, and recording it immediately keeps the row settled.
    let answer =
        serde_json::to_value(sign_in_start_answer(sign_in, &bind_url)).map_err(json_error)?;
    let stored = sign_in_start_marker();
    if let Err(error) = context
        .core
        .store
        .record_command_result(command_id, &fingerprint, account.id, stored)
        .await
    {
        context
            .secrets
            .oauth
            .forget_nonce(context.browser_origin, sign_in)
            .await;
        context.secrets.signins.lock().await.remove(&sign_in);
        return Err(store_error(error));
    }
    Ok(Outcome {
        committed: None,
        result: answer,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// The answer `mcp_sign_in_start` returns and a replay repeats.
fn sign_in_start_answer(sign_in: Id, url: &str) -> McpSignInStartResult {
    McpSignInStartResult {
        sign_in,
        url: url.to_owned(),
    }
}

/// The durable marker a sign-in start records under its command.
///
/// It records only that the start ran. The acting User lives on the receipt's
/// `actor_id`, and the marker deliberately carries no sign-in id or bind URL:
/// those are process memory, and persisting them would let another process
/// hand out a flow it cannot finish.
pub(super) fn sign_in_start_marker() -> Value {
    json!({"started": true})
}

/// Answers a repeated sign-in start from the flow this process still holds.
///
/// The recorded command result proves only who owns the command: the sign-in
/// id and bind URL are process memory. A replay therefore looks the flow up by
/// the command that started it and repeats the identical answer while this
/// process holds it. No matching flow means another process (or a restart)
/// cannot serve it, and the client gets a recoverable conflict instead of a
/// stale id that no process could finish. The recorded answer itself is never
/// repeated, so the old persisted shape cannot leak either.
async fn sign_in_start_replay(
    context: &McpEnv<'_>,
    account: &Account,
    command_id: Id,
    outcome: Outcome,
) -> Result<Outcome, ApiError> {
    let answer = {
        let mut signins = context.secrets.signins.lock().await;
        sweep_sign_ins(&mut signins);
        signins
            .iter()
            .find(|(_, pending)| pending.command == command_id && pending.account == account.id)
            .map(|(sign_in, pending)| sign_in_start_answer(*sign_in, &pending.bind_url))
    };
    let Some(answer) = answer else {
        return Err(ApiError::conflict(
            "this sign-in is no longer available; start it again",
        ));
    };
    Ok(Outcome {
        committed: outcome.committed,
        result: serde_json::to_value(answer).map_err(json_error)?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// The origin a command line's loopback redirect names, when it may receive a
/// browser.
///
/// The command line owns a loopback receiver, so its redirect is plain HTTP on
/// a loopback address with an explicit port. A remote address would let another
/// machine receive the authorization code, and a TLS listener is not what a
/// command line serves. Only the origin is kept: the OAuth client appends the
/// issuer's key and `/callback` to it, and the command line's receiver accepts
/// any callback path.
pub(super) fn loopback_redirect_base(redirect: &str) -> Option<String> {
    let url = reqwest::Url::parse(redirect).ok()?;
    let loopback = url.scheme() == "http"
        && url.host_str().is_some_and(|host| {
            host.trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback())
        })
        && url.port().is_some_and(|port| port != 0)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none();
    if !loopback {
        return None;
    }

    Some(url.origin().ascii_serialization())
}

/// Resolves the OAuth client one sign-in uses.
///
/// The Space's own preconfigured client wins, then the Deployment Operator's
/// client registered for the server's address, and only then dynamic
/// registration. A Space Admin's client keeps its secret in the Vault, so the
/// choice reads the slot rather than the record; a new server has no Space
/// client yet and uses the deployment's or a registered one.
// Only tests resolve a client without starting a sign-in.
#[cfg(test)]
pub(super) async fn sign_in_client(
    context: &McpEnv<'_>,
    server: Option<Id>,
    url: &str,
    space: Option<&neha_record::state::McpOAuthClientView>,
) -> Result<OAuthClientChoice, ApiError> {
    let deployment = context.plugins.snapshot(context.core.config).await?;
    sign_in_client_with(
        context,
        &deployment.oauth_clients,
        server,
        url,
        space.map(|client| (client, crate::secrets::OAuthClientSource::Space)),
        None,
        client_metadata_origin(context),
    )
    .await
}

/// Resolves the OAuth client one sign-in uses from one Deployment snapshot.
async fn sign_in_client_with(
    context: &McpEnv<'_>,
    oauth_clients: &[crate::config::OAuthClientConfig],
    server: Option<Id>,
    url: &str,
    configured: Option<(
        &neha_record::state::McpOAuthClientView,
        crate::secrets::OAuthClientSource,
    )>,
    account: Option<Id>,
    client_metadata_origin: Option<String>,
) -> Result<OAuthClientChoice, ApiError> {
    if let Some((client, source)) = configured {
        let secret_slot = match source {
            crate::secrets::OAuthClientSource::User => Some(account.ok_or_else(|| {
                ApiError::internal("a personal OAuth client names no MCP account")
            })?),
            _ => None,
        };
        let client_secret = if client.has_secret {
            let Some(server) = server else {
                return Err(ApiError::internal(
                    "a preconfigured OAuth client names no MCP server",
                ));
            };
            let stored = context
                .secrets
                .provider_keys
                .mcp_oauth_client_secret(server, secret_slot)
                .await
                .map_err(|_| {
                    ApiError::internal("the MCP server's OAuth client secret cannot be read")
                })?;
            // A record that says the client has a secret but a Vault that holds
            // none describes a connection no sign-in can use: it is refused
            // instead of silently falling back to another client. A secret
            // that belongs to another identity is refused the same way.
            let stored = stored.ok_or_else(|| {
                ApiError::invalid_argument("the MCP server's OAuth client secret is not stored")
            })?;
            if stored.client_id != client.client_id || stored.auth_method != client.auth_method {
                return Err(ApiError::invalid_argument(
                    "the MCP server's OAuth client secret belongs to another client",
                ));
            }
            Some(stored.secret)
        } else {
            None
        };

        return Ok(OAuthClientChoice {
            client_id: Some(client.client_id.clone()),
            client_secret,
            auth_method: client.auth_method,
            scopes: client.scopes.clone(),
            send_resource: client.send_resource,
            client_source: source,
            space_client: Some(crate::oauth::SignInSpaceClient {
                source,
                client_id: client.client_id.clone(),
                auth_method: client.auth_method,
                scopes: client.scopes.clone(),
                has_secret: client.has_secret,
                generation: client.generation,
            }),
            client_metadata_origin: None,
        });
    }
    if let Some(client) = oauth_clients.iter().find(|client| client.matches(url)) {
        return Ok(OAuthClientChoice {
            client_id: Some(client.client_id.clone()),
            client_secret: client.client_secret.clone(),
            auth_method: client.auth_method,
            scopes: client.scopes.clone(),
            send_resource: client.send_resource,
            space_client: None,
            client_source: crate::secrets::OAuthClientSource::Deployment,
            client_metadata_origin: None,
        });
    }

    Ok(OAuthClientChoice {
        client_metadata_origin,
        ..OAuthClientChoice::dynamic()
    })
}

/// The public HTTPS origin this Space serves Client ID Metadata Documents at.
///
/// An authorization server fetches a Client ID Metadata Document from the
/// Space's public address, so a Local Space's loopback origin, an HTTP origin,
/// or a private address cannot be one. The origin is the Space's browser origin
/// — the same base the sign-in's redirect URI is built from — because the
/// metadata document names that redirect URI and the callback must arrive on
/// the origin that started the flow.
pub(crate) fn client_metadata_origin(context: &McpEnv<'_>) -> Option<String> {
    crate::oauth::public_https_origin(context.browser_origin)
}

/// A fresh random value for one browser flow's nonce or bind ticket: 32
/// random bytes, base64url without padding.
fn random_nonce() -> String {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    BASE64_URL_SAFE_NO_PAD.encode(bytes)
}

/// Answers what became of a browser sign-in.
///
/// Only the account that started a sign-in may read it. Another account reads
/// "not found" so the answer cannot confirm that a sign-in exists.
pub(super) async fn mcp_sign_in_status(
    context: &McpEnv<'_>,
    account: &Account,
    sign_in: Id,
) -> Result<Outcome, ApiError> {
    Ok(Outcome {
        committed: None,
        result: sign_in_status_result(context, account, sign_in).await?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Builds the answer one account's poll of a sign-in reads.
///
/// A finished sign-in is connected when a call by this account would reach the
/// server with the credential it would find: a stored token alone claims
/// nothing.
async fn sign_in_status_result(
    context: &McpEnv<'_>,
    account: &Account,
    sign_in: Id,
) -> Result<Value, ApiError> {
    let (state, server, reason, finished) = {
        let mut signins = context.secrets.signins.lock().await;
        sweep_sign_ins(&mut signins);
        let Some(pending) = signins.get(&sign_in) else {
            return Err(ApiError::not_found("no such MCP sign-in"));
        };
        if pending.account != account.id {
            return Err(ApiError::not_found("no such MCP sign-in"));
        }
        let (state, server, reason) = match &pending.status {
            // An admitted flow is still in flight: its callback or command
            // line finish is exchanging the code, so its client keeps reading
            // the same pending answer it read before.
            SignInStatus::Pending | SignInStatus::Executing => {
                (McpSignInState::Pending, pending.server, None)
            }
            SignInStatus::Finished { server } => (McpSignInState::Finished, Some(*server), None),
            SignInStatus::Failed { reason } => {
                (McpSignInState::Failed, pending.server, Some(reason.clone()))
            }
        };
        let finished = match &pending.status {
            SignInStatus::Finished { server } => Some(*server),
            SignInStatus::Pending | SignInStatus::Executing | SignInStatus::Failed { .. } => None,
        };
        (state, server, reason, finished)
    };
    // A finished sign-in is connected when a call by this account would reach
    // the server; it reports the same reachability `mcp_list` does.
    let connected = match finished {
        Some(server) => mcp_reader_reachable(context, server, account.id).await?,
        None => false,
    };

    serde_json::to_value(McpSignInStatusResult {
        sign_in,
        state,
        server,
        connected,
        reason,
    })
    .map_err(json_error)
}

/// Whether an authorization response's `iss` fits the plan.
///
/// RFC 9207's `iss` names the authorization server that answered. A present
/// value must equal the plan's issuer byte for byte, whatever the metadata
/// said. An absent value is admitted only when the authorization server's
/// metadata did not advertise `authorization_response_iss_parameter_supported`:
/// a server that promised the parameter would leave a mix-up undetectable if
/// the omission were tolerated. Both the browser callback and the command
/// line's finish read this one rule.
pub(crate) fn accepts_response_issuer(plan: &crate::oauth::SignInPlan, iss: Option<&str>) -> bool {
    match iss {
        // The plan carries the authorization server metadata's canonical
        // issuer, so the callback compares it as RFC 9207 requires: exactly.
        Some(iss) => iss == plan.issuer,
        None => !plan.iss_required,
    }
}

/// What one command line finish decides to do.
///
/// The decision is taken under the sign-ins lock, so a redelivery of the same
/// finish cannot race the delivery that finished the flow.
enum FinishStep {
    /// The flow already finished: answer its finished status again.
    AlreadyFinished,
    /// The flow already failed: answer its failure again, unchanged.
    AlreadyFailed {
        /// The fixed explanation the poll reads.
        reason: String,
    },
    /// The flow is still pending: this delivery admitted it and exchanges its
    /// code.
    Proceed(Box<PendingExchange>),
}

/// Finishes a sign-in a command line started on its own loopback redirect.
///
/// Only the account that started the flow finishes it, only a flow the command
/// line owns, only a flow still pending and young, only with the state token
/// the plan named, and only when the code arrived on the path the plan's
/// issuer-keyed redirect registered: the code is exchanged for the account
/// whose loopback receiver got it. RFC 9207's `iss` must match the plan
/// whenever it is present, and must be present when the authorization server's
/// metadata advertised that every authorization response carries it. The
/// answer is the one a poll reads.
///
/// Admitting the exchange marks the flow executing under the sign-ins lock;
/// the token request then runs outside it. When the exchange returns, the
/// delivery re-reads the status under the same lock: a newer sign-in that
/// replaced the flow while the token was in flight leaves the flow failed and
/// the token is discarded with nothing written, otherwise the commit and its
/// `Finished` status are one step under that lock.
///
/// A redelivered finish is idempotent: a flow that already finished answers
/// its finished status again (the reachability probe may run again) without
/// changing its status, the Vault, or the record, and a flow that already
/// failed keeps its failure. Only a pending flow exchanges a code.
pub(super) async fn mcp_sign_in_finish(
    context: &McpEnv<'_>,
    account: &Account,
    sign_in: Id,
    code: String,
    state: String,
    path: Option<String>,
    iss: Option<String>,
) -> Result<Outcome, ApiError> {
    if code.is_empty() {
        return Err(ApiError::invalid_argument(
            "a command line sign-in needs the authorization code its receiver got",
        ));
    }
    // Consume the flow's state under the lock: the checks and the single use
    // are one decision. The token exchange itself must not hold the sign-ins.
    let decision = {
        let mut signins = context.secrets.signins.lock().await;
        sweep_sign_ins(&mut signins);
        let Some(pending) = signins.get_mut(&sign_in) else {
            return Err(ApiError::not_found("no such MCP sign-in"));
        };
        if pending.account != account.id {
            return Err(ApiError::not_found("no such MCP sign-in"));
        }
        if !pending.cli {
            return Err(ApiError::invalid_argument(
                "a browser sign-in finishes in the browser, not from the command line",
            ));
        }
        // A flow that already ended is answered with what it became. Its status
        // is terminal, so a retried command or a lost answer cannot turn a
        // finished sign-in failed or overwrite a failure's reason.
        match &pending.status {
            SignInStatus::Finished { .. } => FinishStep::AlreadyFinished,
            SignInStatus::Failed { reason } => FinishStep::AlreadyFailed {
                reason: reason.clone(),
            },
            // Another delivery already claimed the flow and is exchanging its
            // code: a second finish must not exchange the code again. The
            // claim is the flow's admission, so the refusal changes nothing.
            SignInStatus::Executing => {
                return Err(ApiError::invalid_argument(SIGN_IN_INCOMPLETE));
            }
            SignInStatus::Pending => {
                // A flow is usable only while it is pending and young: the
                // sweeper marks an expired one failed but keeps its state, so
                // the age decides here, before any code is exchanged or
                // recorded.
                if pending.created_at.elapsed() >= SIGN_IN_TTL {
                    pending.plan.state.clear();
                    pending.status = SignInStatus::Failed {
                        reason: SIGN_IN_EXPIRED.to_owned(),
                    };
                    FinishStep::AlreadyFailed {
                        reason: SIGN_IN_EXPIRED.to_owned(),
                    }
                } else if !callback_path_matches(&pending.plan.redirect_uri, path.as_deref()) {
                    // The plan's redirect is issuer-keyed, so a code that
                    // arrived on another issuer's path belongs to another
                    // flow: it is refused before the exchange and nothing
                    // changes. A receiver that names no path is refused too.
                    return Err(ApiError::invalid_argument(SIGN_IN_INCOMPLETE));
                } else {
                    let matches = !state.is_empty()
                        && !pending.plan.state.is_empty()
                        && pending.plan.state == state;
                    if !matches {
                        return Err(ApiError::invalid_argument(
                            "the state the authorization server returned is not this sign-in's",
                        ));
                    }
                    // An `iss` that names another authorization server would
                    // hand this flow's code to the wrong issuer, and an
                    // authorization server whose metadata advertised the
                    // parameter always names one.
                    if !accepts_response_issuer(&pending.plan, iss.as_deref()) {
                        pending.plan.state.clear();
                        pending.status = SignInStatus::Failed {
                            reason: SIGN_IN_INCOMPLETE.to_owned(),
                        };
                        return Err(ApiError::invalid_argument(SIGN_IN_INCOMPLETE));
                    }
                    // Admit the exchange: spending the state and marking the
                    // flow executing are one step under the lock, so a second
                    // code for this sign-in finds a mismatch and a newer start
                    // can still replace the flow while the token is in flight.
                    FinishStep::Proceed(Box::new(pending.begin_exchange(sign_in)))
                }
            }
        }
    };
    let pending = match decision {
        FinishStep::AlreadyFinished => {
            // Answer the same finished status the poll reads, touching nothing:
            // the status, the Vault, and the record stay as the finished flow
            // left them. Only the reachability probe is read again.
            return Ok(Outcome {
                committed: None,
                result: sign_in_status_result(context, account, sign_in).await?,
                queued: Vec::new(),
                events: Vec::new(),
            });
        }
        FinishStep::AlreadyFailed { reason } => return Err(ApiError::invalid_argument(reason)),
        FinishStep::Proceed(pending) => *pending,
    };
    let writes = SignInWrites {
        store: context.core.store,
        state: context.core.state,
        secrets: context.secrets.provider_keys,
        locks: context.core.locks,
        mcp_tools: context.plugins.mcp_tools,
        config: context.core.config,
        deployment_plugins: context.plugins.deployment,
    };
    match exchange_and_commit(
        context.secrets.oauth,
        context.secrets.signins,
        &pending,
        &code,
        writes,
    )
    .await
    {
        Err(_) => {
            // The authority's own words stay out of every answer: a client
            // reads one fixed sentence whatever the token endpoint said. A
            // newer start that replaced the flow keeps its terminal sentence.
            Err(ApiError::invalid_argument(SIGN_IN_INCOMPLETE))
        }
        Ok(SignInCommit::Committed { events }) => {
            let result = sign_in_status_result(context, account, sign_in).await?;
            Ok(Outcome {
                // The connection's event is not this command's: a sign-in
                // records under its own id, so the answer names no committed
                // cursor. The dispatch broadcasts the events for the open
                // clients to refresh from.
                committed: None,
                result,
                queued: Vec::new(),
                events,
            })
        }
        // The commit failed: the flow reads the fixed sentence and the record
        // did not change.
        Ok(SignInCommit::Failed { reason }) => Err(ApiError::invalid_argument(reason)),
        // A newer start replaced the flow while its token was in flight: the
        // token is discarded, nothing is written, and the replacement's
        // terminal status stays.
        Ok(SignInCommit::Discarded) => Err(ApiError::invalid_argument(SIGN_IN_INCOMPLETE)),
    }
}

/// Whether the path a command line's loopback receiver got is the one its
/// flow's redirect registered.
///
/// The plan's redirect URI is issuer-keyed (`/{issuer_key}/callback`), so a
/// code that came back on another issuer's path belongs to another flow and is
/// never exchanged. Only the path is compared: the receiver knows its own
/// origin, and a query the callback carried is not part of the redirect. A
/// missing or malformed path does not match.
pub(super) fn callback_path_matches(redirect_uri: &str, received: Option<&str>) -> bool {
    let Some(received) = received else {
        return false;
    };
    // The receiver may pass along the query it received; only the path is the
    // redirect's to compare.
    let received = received.split(['?', '#']).next().unwrap_or_default();
    let Ok(redirect) = reqwest::Url::parse(redirect_uri) else {
        return false;
    };

    redirect.path() == received
}
