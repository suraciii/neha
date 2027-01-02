//! Silent refresh of the OAuth credential one MCP call carries.
//!
//! A server authorized through OAuth stores a versioned envelope in the same
//! Vault slot a pasted static token uses (see [`crate::secrets`]). This module
//! turns that slot into the bearer a call sends: a static token passes straight
//! through, a live access token passes through, and one that reached its refresh
//! window is renewed first. Every renewal of one `(server, slot)` is single
//! flight: callers serialize on a per-slot gate, re-read the Vault after taking
//! it, and only the first arrival contacts the token endpoint. A rotation is
//! written back before the new token is handed out, a terminal refusal is
//! recorded so later calls stop retrying, and a temporary failure falls back to
//! a token that has not reached its expiry.
//!
//! Nothing here returns or logs a credential. The resolved value carries the
//! secrets its server's answers must be scrubbed of, including a preconfigured
//! client secret the call itself never sends.

use neha::id::Id;

use crate::config::{OAuthClientConfig, SecurityPolicy};
use crate::secrets::{
    OAuthClientSecret, OAuthCredential, Secrets, SecretsError, StoredMcpCredential,
};

use crate::oauth::{OAuthClient, OAuthError, OAuthTokenResponse, RefreshRequest, endpoint_allowed};

/// How close to its expiry an access token is refreshed.
///
/// A token renewed this early cannot expire while a request carrying it
/// travels, so a call that needs it never sends one that is already spent.
const REFRESH_SKEW_SECONDS: i64 = 60;

/// Which credential slot one resolved bearer came from.
///
/// The type keeps a Bot identifier from ever being read as a User identifier
/// in OAuth client secret lookups and refresh paths: only
/// [`McpCredentialOwner::User`] carries a User's personal OAuth client.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub(crate) enum McpCredentialOwner {
    /// One User's personal credential slot.
    User(Id),
    /// One shared Bot's static credential slot.
    Bot(Id),
}

/// The token one MCP call carries, and the secrets its answer must be scrubbed
/// of.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ResolvedMcpCredential {
    /// The bearer token, when the server has a credential for this caller.
    token: Option<String>,
    /// Every secret value the server's answers are searched for.
    redactions: Vec<String>,
    /// Whether the token came from an OAuth sign-in rather than a pasted one.
    oauth: bool,
    /// The slot the token was selected from.
    owner: Option<McpCredentialOwner>,
    /// The sign-in an OAuth credential descends from, when it is OAuth.
    authorization: Option<Id>,
}

impl ResolvedMcpCredential {
    /// The bearer token a request carries, when there is one.
    pub(crate) fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// The secret values one answer of this server must be scrubbed of.
    pub(crate) fn redactions(&self) -> &[String] {
        &self.redactions
    }

    /// Whether the credential is an OAuth token pair rather than a static
    /// token.
    pub(crate) fn is_oauth(&self) -> bool {
        self.oauth
    }

    /// The slot the credential was selected from.
    pub(crate) fn owner(&self) -> Option<McpCredentialOwner> {
        self.owner
    }

    /// The sign-in an OAuth credential descends from, when it is OAuth.
    pub(crate) fn authorization(&self) -> Option<Id> {
        self.authorization
    }

    /// The credential of a server the caller holds none for.
    pub(crate) fn anonymous() -> Self {
        Self {
            token: None,
            redactions: Vec::new(),
            oauth: false,
            owner: None,
            authorization: None,
        }
    }

    /// A static token credential, which never refreshes.
    pub(crate) fn static_token(token: Option<String>) -> Self {
        Self {
            redactions: token.clone().into_iter().collect(),
            token,
            oauth: false,
            owner: None,
            authorization: None,
        }
    }

    /// Records the slot a static credential came from.
    pub(crate) fn with_owner(mut self, owner: Option<McpCredentialOwner>) -> Self {
        self.owner = owner;
        self
    }
}

impl std::fmt::Debug for ResolvedMcpCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The token and every redaction are credentials: a value printed for a
        // log only says whether one exists.
        formatter
            .debug_struct("ResolvedMcpCredential")
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("redactions", &self.redactions.len())
            .field("oauth", &self.oauth)
            .field("owner", &self.owner)
            .field("authorization", &self.authorization)
            .finish()
    }
}

/// Why one MCP call's credential could not be resolved.
///
/// The reason is a fixed word a client may show: it never names a token, an
/// endpoint, or a provider's error text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum McpCredentialError {
    /// The credential is absent or the authorization server refused it; the
    /// person must sign in again.
    AuthRequired,
    /// The token endpoint could not be reached and the stored token is spent.
    Unreachable,
    /// The credential cannot be used: it is unreadable, outside this
    /// deployment's transport rule, or its client secret is missing.
    Failed,
    /// A credential slot does not decode. The call fails before any request.
    Corrupt,
}

impl McpCredentialError {
    /// The fixed reason a client may read.
    ///
    /// A slot that does not decode is reported as a failed credential: the
    /// reasons a Run or a listing shows stay the fixed set of `auth_required`,
    /// `unreachable`, and `failed`.
    pub(crate) const fn reason(self) -> &'static str {
        match self {
            Self::AuthRequired => "auth_required",
            Self::Unreachable => "unreachable",
            Self::Failed | Self::Corrupt => "failed",
        }
    }
}

/// Resolves the bearer one MCP call by `acting` carries for `server`.
///
/// The named Bot's static slot is read first when one is named, otherwise the
/// acting User's own slot; a retired Space-shared slot never answers. A static
/// token is sent unchanged, a live OAuth token is sent as it is, and one
/// inside its refresh window is renewed first. `deployment` supplies a
/// preconfigured client's secret for a refresh when the Vault holds none, and
/// `security` is the transport rule the stored token endpoint is checked
/// against.
///
/// # Errors
///
/// Returns [`McpCredentialError::AuthRequired`] when the authorization server
/// definitively refused the credential, [`McpCredentialError::Unreachable`]
/// when a temporary failure left no token that is known to be valid, and
/// [`McpCredentialError::Failed`] or [`McpCredentialError::Corrupt`] when the
/// credential cannot be used at all.
pub(crate) async fn resolve_mcp_bearer(
    secrets: &Secrets,
    oauth: &OAuthClient,
    server: Id,
    acting: Id,
    bot: Option<Id>,
    security: SecurityPolicy,
    deployment: &[OAuthClientConfig],
) -> Result<ResolvedMcpCredential, McpCredentialError> {
    let resolved = async {
        let (owner, stored, _sealed) = read_slot(secrets, server, acting, bot).await?;
        let Some(stored) = stored else {
            return Ok::<_, McpCredentialError>(ResolvedMcpCredential::anonymous());
        };
        let credential = match &stored {
            StoredMcpCredential::Static(_) => {
                return resolve_stored(secrets, server, &stored, owner, deployment).await;
            }
            StoredMcpCredential::OAuth(credential) => credential.clone(),
        };
        if credential.refresh_failed {
            return Err(McpCredentialError::AuthRequired);
        }
        if !credential.needs_refresh(unix_seconds_now(), REFRESH_SKEW_SECONDS) {
            return resolve_stored(secrets, server, &stored, owner, deployment).await;
        }

        refresh_singleflight(
            secrets,
            oauth,
            server,
            owner,
            &credential,
            security,
            deployment,
            false,
        )
        .await
    }
    .await?;
    with_connection_redactions(secrets, server, acting, resolved, deployment).await
}

/// Adds the connection secrets one answer must be scrubbed of.
///
/// A Deployment client secret never reaches the MCP server, and a server with
/// no credential sends none, yet both are credentials in scope. The list is
/// bounded by the configuration and the matcher ignores short values.
async fn with_connection_redactions(
    secrets: &Secrets,
    server: Id,
    acting: Id,
    mut resolved: ResolvedMcpCredential,
    deployment: &[OAuthClientConfig],
) -> Result<ResolvedMcpCredential, McpCredentialError> {
    for client in deployment {
        if let Some(secret) = &client.client_secret {
            resolved.redactions.push(secret.clone());
        }
    }
    // Every credential path scrubs the server's Space client secret and the
    // acting member's personal override secret too: a later configuration may
    // be echoed by a server that never received it. A row that cannot be read
    // refuses the call rather than leaving a secret unscrubbed.
    let mut slots = vec![None, Some(acting)];
    if let Some(McpCredentialOwner::User(owner)) = resolved.owner()
        && owner != acting
    {
        slots.push(Some(owner));
    }
    for slot in slots {
        if let Some(client) = client_secret(secrets, server, slot).await? {
            resolved.redactions.push(client.secret);
        }
    }
    Ok(resolved)
}

/// Renews the credential one MCP call carried after the server refused it,
/// whether or not its recorded expiry has passed.
///
/// The rejected credential binds the retry: a rotation that already replaced it
/// is reused instead of refreshed twice, and a different slot means the request
/// would change identity, so the caller must not retry. A static token and an
/// OAuth credential without a refresh token have nothing to renew.
///
/// # Errors
///
/// The same failures as [`resolve_mcp_bearer`].
#[allow(clippy::too_many_arguments)]
pub(crate) async fn refresh_after_rejection(
    secrets: &Secrets,
    oauth: &OAuthClient,
    server: Id,
    acting: Id,
    bot: Option<Id>,
    security: SecurityPolicy,
    deployment: &[OAuthClientConfig],
    stale: &ResolvedMcpCredential,
) -> Result<ResolvedMcpCredential, McpCredentialError> {
    let resolved = async {
        // A static token has nothing to renew: retrying a refused request with
        // a rotated static token would run it under a different credential.
        let Some(stale_auth) = stale.authorization() else {
            return Err(McpCredentialError::AuthRequired);
        };
        let (owner, stored, _sealed) = read_slot(secrets, server, acting, bot).await?;
        let Some(stored) = stored else {
            return Err(McpCredentialError::AuthRequired);
        };
        // Another account's slot now answers the call: retrying would make the
        // refused request run as a different identity.
        if owner != stale.owner() {
            return Err(McpCredentialError::AuthRequired);
        }
        if stored.bearer() != stale.token().unwrap_or_default() {
            // Only the same authorization may rotate under a refused request.
            // A new sign-in, a static token, or another mailbox is a different
            // identity: retrying the approved request would run it as that one.
            if stored.oauth().map(|credential| credential.authorization) != Some(stale_auth) {
                return Err(McpCredentialError::AuthRequired);
            }
            return resolve_stored(secrets, server, &stored, owner, deployment).await;
        }
        let credential = match &stored {
            StoredMcpCredential::Static(_) => return Err(McpCredentialError::AuthRequired),
            StoredMcpCredential::OAuth(credential) => credential.clone(),
        };
        if credential.refresh_failed || credential.refresh_token.is_none() {
            return Err(McpCredentialError::AuthRequired);
        }

        let renewed = refresh_singleflight(
            secrets,
            oauth,
            server,
            owner,
            &credential,
            security,
            deployment,
            true,
        )
        .await?;
        // A new sign-in, a replacement, or a delete that won the race is a
        // different authorization: the refused request must not run again
        // under it.
        if renewed.authorization() != Some(stale_auth) {
            return Err(McpCredentialError::AuthRequired);
        }
        Ok(renewed)
    }
    .await?;
    // The refused request already sent the stale credential. Both it and the
    // renewed one must be scrubbed from the answer that follows.
    let mut resolved = resolved;
    resolved
        .redactions
        .extend(stale.redactions().iter().cloned());
    with_connection_redactions(secrets, server, acting, resolved, deployment).await
}

/// Reads the credential slot a call selects: the Bot's static slot first when
/// one is named, otherwise the acting User's own slot. A retired Space-shared
/// credential slot is never read.
async fn read_slot(
    secrets: &Secrets,
    server: Id,
    acting: Id,
    bot: Option<Id>,
) -> Result<
    (
        Option<McpCredentialOwner>,
        Option<StoredMcpCredential>,
        Option<Vec<u8>>,
    ),
    McpCredentialError,
> {
    if let Some(bot_id) = bot {
        match secrets.stored_bot_mcp_credential_slot(server, bot_id).await {
            Ok(Some((stored, sealed))) => {
                return Ok((
                    Some(McpCredentialOwner::Bot(bot_id)),
                    Some(stored),
                    Some(sealed),
                ));
            }
            Ok(None) => {}
            Err(error) => return Err(slot_error(error)),
        }
    }
    match secrets
        .stored_mcp_credential_slot(server, Some(acting))
        .await
    {
        Ok(Some((stored, sealed))) => Ok((
            Some(McpCredentialOwner::User(acting)),
            Some(stored),
            Some(sealed),
        )),
        Ok(None) => Ok((None, None, None)),
        Err(error) => Err(slot_error(error)),
    }
}

/// Classifies one Vault failure: a slot that does not decode is corrupt, and
/// every other failure leaves the credential unusable.
fn slot_error(error: SecretsError) -> McpCredentialError {
    match error {
        SecretsError::Corrupt => McpCredentialError::Corrupt,
        _ => McpCredentialError::Failed,
    }
}

/// Builds the resolved credential of one stored slot.
///
/// The redactions cover every secret the slot and its server hold, so a
/// response cannot echo one back unscrubbed.
async fn resolve_stored(
    secrets: &Secrets,
    server: Id,
    stored: &StoredMcpCredential,
    owner: Option<McpCredentialOwner>,
    deployment: &[OAuthClientConfig],
) -> Result<ResolvedMcpCredential, McpCredentialError> {
    let mut redactions = stored.secret_values();
    let client_slot = match stored.oauth() {
        Some(credential) if credential.client_source == crate::secrets::OAuthClientSource::User => {
            match owner {
                Some(McpCredentialOwner::User(user)) => Some(user),
                _ => return Err(McpCredentialError::Failed),
            }
        }
        _ => None,
    };
    redactions.extend(
        client_secret(secrets, server, client_slot)
            .await?
            .map(|client| client.secret),
    );
    // A Deployment Operator's client secret refreshes this credential when the
    // Space configured no client of its own. It is never sent to the MCP
    // server, but the server's answers still must not be able to echo it.
    if let Some(credential) = stored.oauth()
        && let Some(client) = deployment
            .iter()
            .find(|client| client.matches(&credential.resource))
    {
        redactions.extend(client.client_secret.clone());
    }

    Ok(ResolvedMcpCredential {
        token: Some(stored.bearer().to_owned()),
        redactions,
        oauth: stored.oauth().is_some(),
        owner,
        authorization: stored.oauth().map(|credential| credential.authorization),
    })
}

/// Opens one server's preconfigured OAuth client secret.
async fn client_secret(
    secrets: &Secrets,
    server: Id,
    user: Option<Id>,
) -> Result<Option<OAuthClientSecret>, McpCredentialError> {
    match secrets.mcp_oauth_client_secret(server, user).await {
        Ok(secret) => Ok(secret),
        Err(error) => Err(slot_error(error)),
    }
}

/// Renews one credential on its slot's single-flight gate.
///
/// The gate is taken before the Vault is read again, so a caller that waited
/// behind a finished renewal uses the value that renewal wrote instead of
/// contacting the token endpoint a second time.
#[allow(clippy::too_many_arguments)]
async fn refresh_singleflight(
    secrets: &Secrets,
    oauth: &OAuthClient,
    server: Id,
    owner: Option<McpCredentialOwner>,
    stale: &OAuthCredential,
    security: SecurityPolicy,
    deployment: &[OAuthClientConfig],
    forced: bool,
) -> Result<ResolvedMcpCredential, McpCredentialError> {
    let user = refresh_user(owner)?;
    let gate = secrets.mcp_refresh_gate(server, Some(user));
    let result = {
        let _guard = gate.lock().await;
        refresh_locked(
            secrets, oauth, server, owner, stale, security, deployment, forced,
        )
        .await
    };
    // Only a gate no other caller holds is forgotten: the map keeps one another
    // caller is waiting on, or the next caller would start a second flight
    // beside it.
    drop(gate);
    secrets.forget_mcp_refresh_gate(server, Some(user));

    result
}

/// Returns the User a refreshable OAuth slot belongs to.
///
/// Only a User slot can hold an OAuth envelope; a Bot slot holds a static
/// token and never reaches the refresh path. Refusing every other owner keeps
/// a Bot identifier from ever being used as a User identifier.
fn refresh_user(owner: Option<McpCredentialOwner>) -> Result<Id, McpCredentialError> {
    match owner {
        Some(McpCredentialOwner::User(user)) => Ok(user),
        _ => Err(McpCredentialError::Failed),
    }
}

/// Renews one credential after its slot's gate was taken.
#[allow(clippy::too_many_arguments)]
async fn refresh_locked(
    secrets: &Secrets,
    oauth: &OAuthClient,
    server: Id,
    owner: Option<McpCredentialOwner>,
    stale: &OAuthCredential,
    security: SecurityPolicy,
    deployment: &[OAuthClientConfig],
    forced: bool,
) -> Result<ResolvedMcpCredential, McpCredentialError> {
    let user = refresh_user(owner)?;
    let (stored, sealed) = match secrets.stored_mcp_credential_slot(server, Some(user)).await {
        Ok(Some((stored, sealed))) => (stored, sealed),
        Ok(None) => {
            // The credential was removed while this call waited for the gate.
            return Ok(ResolvedMcpCredential::anonymous());
        }
        Err(error) => return Err(slot_error(error)),
    };
    let credential = match &stored {
        StoredMcpCredential::Static(_) => {
            return resolve_stored(secrets, server, &stored, owner, deployment).await;
        }
        StoredMcpCredential::OAuth(credential) => credential.clone(),
    };
    if credential.refresh_failed {
        return Err(McpCredentialError::AuthRequired);
    }
    // A different access token means a renewal finished while this call waited
    // for the gate, or a new sign-in replaced the credential: the stored value
    // is the one to use.
    if credential.access_token != stale.access_token {
        return resolve_stored(secrets, server, &stored, owner, deployment).await;
    }
    if !forced && !credential.needs_refresh(unix_seconds_now(), REFRESH_SKEW_SECONDS) {
        return resolve_stored(secrets, server, &stored, owner, deployment).await;
    }
    // A credential written while this deployment admitted loopback endpoints
    // cannot be refreshed against an address the policy now refuses.
    if !endpoint_allowed(&credential.token_endpoint, &security) {
        return Err(McpCredentialError::Failed);
    }

    // The Space's own client secret wins; a Deployment Operator's client secret
    // stands in for a server the Space configured no client for. A secret is
    // never copied into the token slot. The client identity must be the one the
    // envelope was issued to: a renamed or replaced client needs a new sign-in,
    // not its secret sent beside another client's id.
    let deployment_client = deployment.iter().find(|client| {
        client.matches(&credential.resource)
            && client.client_id == credential.client_id
            && client.auth_method == credential.auth_method
    });
    // The envelope records where its client came from: a later Space client
    // must not replace a DCR or Deployment client's refresh credential.
    let secret = match credential.client_source {
        crate::secrets::OAuthClientSource::Dynamic => None,
        crate::secrets::OAuthClientSource::Space => {
            match client_secret(secrets, server, None).await? {
                // A secret whose identity is not the envelope's client must
                // never be sent: `set` may have replaced the row between reads.
                Some(client)
                    if client.client_id != credential.client_id
                        || client.auth_method != credential.auth_method =>
                {
                    return Err(McpCredentialError::Failed);
                }
                Some(client) => credential
                    .auth_method
                    .presents_secret()
                    .then_some(client.secret),
                None if credential.auth_method.presents_secret() => {
                    return Err(McpCredentialError::Failed);
                }
                None => None,
            }
        }
        crate::secrets::OAuthClientSource::User => {
            if credential.auth_method.presents_secret() {
                match client_secret(secrets, server, Some(user)).await? {
                    // A secret whose identity is not the envelope's client must
                    // never be sent: `set` may have replaced the row between reads.
                    Some(client)
                        if client.client_id == credential.client_id
                            && client.auth_method == credential.auth_method =>
                    {
                        Some(client.secret)
                    }
                    _ => return Err(McpCredentialError::Failed),
                }
            } else {
                // A public client such as X's Native App presents no secret; the
                // stored envelope already carries its client id and auth method.
                None
            }
        }
        crate::secrets::OAuthClientSource::Deployment => {
            if credential.auth_method.presents_secret() {
                let Some(client) = deployment_client else {
                    return Err(McpCredentialError::Failed);
                };
                let Some(secret) = client.client_secret.clone() else {
                    return Err(McpCredentialError::Failed);
                };
                Some(secret)
            } else {
                None
            }
        }
    };

    match oauth
        .refresh(
            RefreshRequest {
                refresh_token: credential.refresh_token.as_deref(),
                token_endpoint: &credential.token_endpoint,
                send_resource: credential.send_resource,
                resource: &credential.resource,
                client_id: &credential.client_id,
                auth_method: credential.auth_method,
            },
            secret.as_deref(),
        )
        .await
    {
        Ok(answer) => {
            let refreshed = refreshed_credential(&credential, answer, unix_seconds_now());
            // The row is replaced only while it still holds the value this
            // flight read: a sign-in, replacement, or removal that landed while
            // the token request ran wins, and this rotation is discarded.
            match secrets
                .replace_stored_mcp_credential(
                    server,
                    Some(user),
                    &sealed,
                    &StoredMcpCredential::OAuth(refreshed.clone()),
                )
                .await
            {
                Ok(true) => {
                    let mut redactions = refreshed.secret_values();
                    redactions.extend(secret);
                    Ok(ResolvedMcpCredential {
                        token: Some(refreshed.access_token),
                        redactions,
                        oauth: true,
                        owner,
                        authorization: Some(refreshed.authorization),
                    })
                }
                Ok(false) => resolve_slot_now(secrets, server, owner, deployment).await,
                Err(_) => Err(McpCredentialError::Failed),
            }
        }
        Err(OAuthError::Refused(code)) if terminal_refusal(&code) => {
            // A refused refresh token cannot work until a person signs in
            // again: recording it stops every later call from asking. The same
            // conditional write keeps a newer credential from being marked.
            let mut refused = credential.clone();
            refused.refresh_failed = true;
            match secrets
                .replace_stored_mcp_credential(
                    server,
                    Some(user),
                    &sealed,
                    &StoredMcpCredential::OAuth(refused),
                )
                .await
            {
                Ok(true) => Err(McpCredentialError::AuthRequired),
                Ok(false) => resolve_slot_now(secrets, server, owner, deployment).await,
                Err(_) => Err(McpCredentialError::Failed),
            }
        }
        // A refusal that is not terminal keeps the credential diagnosable: the
        // person is asked to sign in again, without the slot being rewritten.
        Err(OAuthError::Refused(_)) => Err(McpCredentialError::AuthRequired),
        Err(OAuthError::Unreachable(_)) => {
            // A temporary failure may still leave a token the server accepts,
            // but only one that provably has not expired.
            if credential
                .expires_at
                .is_some_and(|expires_at| unix_seconds_now() < expires_at)
            {
                let mut redactions = credential.secret_values();
                redactions.extend(secret);

                Ok(ResolvedMcpCredential {
                    token: Some(credential.access_token),
                    redactions,
                    oauth: true,
                    owner,
                    authorization: Some(credential.authorization),
                })
            } else {
                Err(McpCredentialError::Unreachable)
            }
        }
        Err(OAuthError::Protocol(_)) => Err(McpCredentialError::Failed),
    }
}

/// Resolves whatever one slot holds now, or no credential when it was removed.
async fn resolve_slot_now(
    secrets: &Secrets,
    server: Id,
    owner: Option<McpCredentialOwner>,
    deployment: &[OAuthClientConfig],
) -> Result<ResolvedMcpCredential, McpCredentialError> {
    let user = refresh_user(owner)?;
    match secrets.stored_mcp_credential_slot(server, Some(user)).await {
        Ok(Some((stored, _))) => resolve_stored(secrets, server, &stored, owner, deployment).await,
        Ok(None) => Ok(ResolvedMcpCredential::anonymous()),
        Err(error) => Err(slot_error(error)),
    }
}

/// Whether one refusal ends the refresh token's life.
fn terminal_refusal(code: &str) -> bool {
    matches!(code, "invalid_grant" | "unauthorized_client")
}

/// Builds the credential one refresh committed.
///
/// A rotated refresh token replaces the old one; a response that names none
/// keeps it (RFC 6749 section 6). Everything a later refresh must repeat — the
/// endpoint, the client, the resource switch — comes from the credential that
/// was refreshed.
fn refreshed_credential(
    credential: &OAuthCredential,
    answer: OAuthTokenResponse,
    now: i64,
) -> OAuthCredential {
    OAuthCredential {
        v: 1,
        // A rotation descends from the same authorization as the token it
        // replaces; a new sign-in mints its own.
        authorization: credential.authorization,
        client_source: credential.client_source,
        access_token: answer.access_token,
        refresh_token: answer
            .refresh_token
            .or_else(|| credential.refresh_token.clone()),
        expires_at: answer.expires_in.map(|seconds| now.saturating_add(seconds)),
        token_endpoint: credential.token_endpoint.clone(),
        client_id: credential.client_id.clone(),
        resource: credential.resource.clone(),
        send_resource: credential.send_resource,
        scope: answer.scope.or_else(|| credential.scope.clone()),
        auth_method: credential.auth_method,
        refresh_failed: false,
    }
}

/// Returns the process wall clock in Unix seconds.
fn unix_seconds_now() -> i64 {
    neha_net::auth_state::unix_micros_now() / 1_000_000
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, VecDeque};
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::body::Body;
    use axum::extract::{Form, State};
    use axum::http::{HeaderMap, StatusCode, header::CONTENT_TYPE};
    use axum::response::Response;
    use axum::routing::post;
    use neha::id::Id;
    use neha::record::OAuthTokenAuthMethod;
    use serde_json::json;

    use super::{
        McpCredentialError, McpCredentialOwner, refresh_after_rejection, resolve_mcp_bearer,
    };
    use crate::config::SecurityPolicy;
    use crate::home::Home;
    use crate::oauth::OAuthClient;
    use crate::secrets::{OAuthCredential, Secrets, StoredMcpCredential};

    /// One token request: the headers and the decoded form it carried.
    type Requests = Arc<Mutex<Vec<(HeaderMap, HashMap<String, String>)>>>;

    /// How the fake token endpoint answers one request.
    #[derive(Clone)]
    enum Answer {
        /// A bearer answer.
        Bearer {
            access_token: &'static str,
            refresh_token: Option<&'static str>,
            expires_in: Option<i64>,
        },
        /// A refusal with one OAuth error code.
        Refused(&'static str),
        /// A server error: temporary, not a refusal.
        ServerError,
    }

    /// One fake authorization server token endpoint.
    struct FakeTokenServer {
        base: String,
        requests: Requests,
        task: tokio::task::JoinHandle<()>,
    }

    impl FakeTokenServer {
        /// Starts a server that answers the test's requests in order.
        async fn start(answers: Vec<Answer>) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let state = Arc::new(FakeState {
                answers: Mutex::new(answers.into()),
                requests: Arc::new(Mutex::new(Vec::new())),
            });
            let app = Router::new()
                .route("/token", post(token))
                .with_state(state.clone());
            let task = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });

            Self {
                base,
                requests: state.requests.clone(),
                task,
            }
        }

        /// The token requests that arrived.
        fn requests(&self) -> Vec<(HeaderMap, HashMap<String, String>)> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Drop for FakeTokenServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// The state one fake token endpoint reads.
    struct FakeState {
        answers: Mutex<VecDeque<Answer>>,
        requests: Requests,
    }

    /// Answers the next token request with the test's next answer.
    async fn token(
        State(state): State<Arc<FakeState>>,
        headers: HeaderMap,
        Form(form): Form<HashMap<String, String>>,
    ) -> Response {
        state.requests.lock().unwrap().push((headers, form));
        let answer = state
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Answer::Bearer {
                access_token: "unexpected",
                refresh_token: None,
                expires_in: Some(3600),
            });
        match answer {
            Answer::Bearer {
                access_token,
                refresh_token,
                expires_in,
            } => {
                let mut body = json!({
                    "access_token": access_token,
                    "token_type": "Bearer",
                });
                if let Some(token) = refresh_token {
                    body["refresh_token"] = json!(token);
                }
                if let Some(seconds) = expires_in {
                    body["expires_in"] = json!(seconds);
                }
                Response::builder()
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap()
            }
            Answer::Refused(code) => Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"error": code}).to_string()))
                .unwrap(),
            Answer::ServerError => Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .body(Body::empty())
                .unwrap(),
        }
    }

    /// Opens one test Space's Vault.
    async fn space() -> (tempfile::TempDir, Secrets) {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();

        (directory, secrets)
    }

    /// Returns the process wall clock in Unix seconds.
    fn now_seconds() -> i64 {
        neha_net::auth_state::unix_micros_now() / 1_000_000
    }

    /// The acting User the test helpers resolve credentials for.
    fn acting() -> Id {
        Id::from_deterministic(0, &[b"mcp-refresh-acting"])
    }

    /// One stored OAuth credential.
    fn credential(token_endpoint: &str, expires_at: Option<i64>) -> OAuthCredential {
        OAuthCredential {
            v: 1,
            authorization: Id::new(),
            client_source: crate::secrets::OAuthClientSource::Dynamic,
            access_token: "access-1".to_owned(),
            refresh_token: Some("refresh-1".to_owned()),
            expires_at,
            token_endpoint: token_endpoint.to_owned(),
            client_id: "client-1".to_owned(),
            resource: "https://mcp.example/mcp".to_owned(),
            send_resource: true,
            scope: Some("mail".to_owned()),
            auth_method: OAuthTokenAuthMethod::None,
            refresh_failed: false,
        }
    }

    /// Stores one credential in a server's acting User slot.
    async fn store(secrets: &Secrets, server: Id, credential: &OAuthCredential) {
        secrets
            .store_stored_mcp_credential(
                server,
                Some(acting()),
                &StoredMcpCredential::OAuth(credential.clone()),
            )
            .await
            .unwrap();
    }

    /// Returns the OAuth envelope a server's acting User slot holds.
    async fn stored(secrets: &Secrets, server: Id) -> OAuthCredential {
        secrets
            .stored_mcp_credential(server, Some(acting()))
            .await
            .unwrap()
            .expect("the slot holds a credential")
            .oauth()
            .expect("the slot holds the OAuth envelope")
            .clone()
    }

    /// Resolves one server's bearer with the default policy and no deployment
    /// clients.
    async fn resolve(
        secrets: &Secrets,
        server: Id,
    ) -> Result<super::ResolvedMcpCredential, McpCredentialError> {
        resolve_mcp_bearer(
            secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            SecurityPolicy::default(),
            &[],
        )
        .await
    }

    #[tokio::test]
    async fn a_static_token_passes_straight_through() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        secrets
            .store_mcp_credential(server, Some(acting()), "static-token")
            .await
            .unwrap();
        let token_server = FakeTokenServer::start(Vec::new()).await;

        let resolved = resolve(&secrets, server).await.unwrap();

        assert_eq!(resolved.token(), Some("static-token"));
        assert!(!resolved.is_oauth());
        assert_eq!(
            resolved.redactions().to_vec(),
            vec!["static-token".to_owned()]
        );
        assert!(
            token_server.requests().is_empty(),
            "a static token is never refreshed"
        );
    }

    #[tokio::test]
    async fn a_bot_credential_wins_over_the_acting_users_personal_credential() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        secrets
            .store_mcp_credential(server, Some(acting()), "user-token")
            .await
            .unwrap();
        secrets
            .store_bot_mcp_credential(server, bot, "bot-token")
            .await
            .unwrap();

        let with_bot = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            Some(bot),
            SecurityPolicy::default(),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(with_bot.token(), Some("bot-token"));
        assert_eq!(with_bot.owner(), Some(McpCredentialOwner::Bot(bot)));
        assert_eq!(
            with_bot.redactions().to_vec(),
            vec!["bot-token".to_owned()],
            "only the Bot slot's token is scrubbed for a Bot-identity call"
        );

        let personal = resolve(&secrets, server).await.unwrap();
        assert_eq!(personal.token(), Some("user-token"));
        assert_eq!(personal.owner(), Some(McpCredentialOwner::User(acting())));

        // A Bot without its own slot falls back to the acting User's personal
        // credential.
        let fallback = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            Some(other_bot),
            SecurityPolicy::default(),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(fallback.token(), Some("user-token"));
        assert_eq!(fallback.owner(), Some(McpCredentialOwner::User(acting())));
    }

    #[tokio::test]
    async fn a_bot_owner_never_enters_personal_oauth_client_secret_lookup_or_refresh() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let bot = Id::new();
        secrets
            .store_bot_mcp_credential(server, bot, "bot-token")
            .await
            .unwrap();
        // Plant a personal OAuth client secret under the Bot's identifier: a
        // typed owner must never look it up as if the Bot were a User.
        secrets
            .store_mcp_oauth_client_secret(
                server,
                Some(bot),
                "bot-client",
                OAuthTokenAuthMethod::ClientSecretBasic,
                "bot-id-client-secret",
            )
            .await
            .unwrap();
        let resolved = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            Some(bot),
            SecurityPolicy::default(),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(resolved.token(), Some("bot-token"));
        assert!(
            !resolved
                .redactions()
                .iter()
                .any(|secret| secret == "bot-id-client-secret"),
            "a Bot owner never resolves a personal OAuth client secret"
        );
        assert_eq!(
            super::refresh_user(Some(McpCredentialOwner::Bot(bot))),
            Err(McpCredentialError::Failed)
        );
        assert_eq!(super::refresh_user(None), Err(McpCredentialError::Failed));

        // An OAuth envelope claiming a User-sourced client under a Bot owner is
        // refused instead of reading the Bot identifier as a User identifier.
        let mut oauth = credential("https://auth.example/token", None);
        oauth.client_source = crate::secrets::OAuthClientSource::User;
        assert_eq!(
            super::resolve_stored(
                &secrets,
                server,
                &StoredMcpCredential::OAuth(oauth),
                Some(McpCredentialOwner::Bot(bot)),
                &[],
            )
            .await,
            Err(McpCredentialError::Failed)
        );
    }

    #[tokio::test]
    async fn a_live_oauth_token_is_used_without_contacting_the_server() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(Vec::new()).await;
        let credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() + 3600,
        );
        store(&secrets, server, &credential).await;

        let resolved = resolve(&secrets, server).await.unwrap();

        assert_eq!(resolved.token(), Some("access-1"));
        assert!(resolved.is_oauth());
        assert_eq!(
            resolved.redactions().to_vec(),
            vec!["access-1".to_owned(), "refresh-1".to_owned()],
            "both OAuth tokens are scrubbed"
        );
        assert!(token_server.requests().is_empty());
    }

    /// Returns one credential with another expiry, keeping the rest.
    fn credential_at(credential: &OAuthCredential, expires_at: i64) -> OAuthCredential {
        OAuthCredential {
            expires_at: Some(expires_at),
            ..credential.clone()
        }
    }

    #[tokio::test]
    async fn an_expiring_token_is_renewed_and_the_rotation_is_written_back() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![Answer::Bearer {
            access_token: "access-2",
            refresh_token: Some("refresh-2"),
            expires_in: Some(3600),
        }])
        .await;
        let credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() - 10,
        );
        store(&secrets, server, &credential).await;

        let resolved = resolve(&secrets, server).await.unwrap();

        assert_eq!(resolved.token(), Some("access-2"));
        assert!(
            resolved
                .redactions()
                .iter()
                .any(|value| value == "access-2"),
            "{:?}",
            resolved.redactions()
        );
        assert!(
            resolved
                .redactions()
                .iter()
                .any(|value| value == "refresh-2"),
            "{:?}",
            resolved.redactions()
        );

        let written = stored(&secrets, server).await;
        assert_eq!(written.access_token, "access-2");
        assert_eq!(written.refresh_token.as_deref(), Some("refresh-2"));
        assert_eq!(written.scope.as_deref(), Some("mail"));
        assert!(!written.refresh_failed);
        let expires_at = written.expires_at.expect("the lifetime was recorded");
        assert!(
            (expires_at - (now_seconds() + 3600)).abs() <= 5,
            "{expires_at}"
        );

        let requests = token_server.requests();
        assert_eq!(requests.len(), 1);
        let form = &requests[0].1;
        assert_eq!(form["grant_type"], "refresh_token");
        assert_eq!(form["refresh_token"], "refresh-1");
        assert_eq!(form["resource"], "https://mcp.example/mcp");
        assert_eq!(form["client_id"], "client-1");
    }

    #[tokio::test]
    async fn a_refresh_without_a_rotation_keeps_the_refresh_token() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![Answer::Bearer {
            access_token: "access-2",
            refresh_token: None,
            expires_in: None,
        }])
        .await;
        let credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() - 10,
        );
        store(&secrets, server, &credential).await;

        let resolved = resolve(&secrets, server).await.unwrap();

        assert_eq!(resolved.token(), Some("access-2"));
        let written = stored(&secrets, server).await;
        assert_eq!(written.refresh_token.as_deref(), Some("refresh-1"));
        assert_eq!(
            written.expires_at, None,
            "a lifetime the server did not name stays unknown"
        );
    }

    #[tokio::test]
    async fn a_client_metadata_document_credential_refreshes_without_a_secret() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![Answer::Bearer {
            access_token: "access-2",
            refresh_token: None,
            expires_in: Some(3600),
        }])
        .await;
        let client_id = "https://space.example/.well-known/neha-oauth-client/0123456789abcdef.json";
        let credential = OAuthCredential {
            client_id: client_id.to_owned(),
            ..credential_at(
                &credential(&format!("{}/token", token_server.base), None),
                now_seconds() - 10,
            )
        };
        store(&secrets, server, &credential).await;

        let resolved = resolve(&secrets, server).await.unwrap();

        assert_eq!(resolved.token(), Some("access-2"));
        let requests = token_server.requests();
        assert_eq!(requests.len(), 1);
        let (headers, form) = &requests[0];
        assert_eq!(form["grant_type"], "refresh_token");
        assert_eq!(
            form["client_id"], client_id,
            "the metadata document URL is the public client identifier"
        );
        assert!(
            !form.contains_key("client_secret"),
            "a client metadata document has no secret"
        );
        assert!(
            headers.get("authorization").is_none(),
            "a public CIMD client presents no Basic credentials"
        );
        assert_eq!(stored(&secrets, server).await.client_id, client_id);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn ten_concurrent_calls_renew_the_credential_once() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![Answer::Bearer {
            access_token: "access-2",
            refresh_token: Some("refresh-2"),
            expires_in: Some(3600),
        }])
        .await;
        let credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() - 10,
        );
        store(&secrets, server, &credential).await;
        let secrets = Arc::new(secrets);
        let oauth = Arc::new(OAuthClient::new());

        let mut tasks = Vec::new();
        for _ in 0..10 {
            let secrets = Arc::clone(&secrets);
            let oauth = Arc::clone(&oauth);
            tasks.push(tokio::spawn(async move {
                resolve_mcp_bearer(
                    &secrets,
                    &oauth,
                    server,
                    acting(),
                    None,
                    SecurityPolicy::default(),
                    &[],
                )
                .await
            }));
        }
        for task in tasks {
            let resolved = task.await.unwrap().unwrap();
            assert_eq!(resolved.token(), Some("access-2"));
        }

        assert_eq!(
            token_server.requests().len(),
            1,
            "one renewal serves every concurrent caller"
        );
        assert_eq!(
            stored(&secrets, server).await.refresh_token.as_deref(),
            Some("refresh-2"),
            "the rotation is written once"
        );
    }

    #[tokio::test]
    async fn a_refused_refresh_is_recorded_and_not_retried() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![
            Answer::Refused("invalid_grant"),
            Answer::Bearer {
                access_token: "access-2",
                refresh_token: None,
                expires_in: Some(3600),
            },
        ])
        .await;
        let credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() - 10,
        );
        store(&secrets, server, &credential).await;

        let error = resolve(&secrets, server).await.unwrap_err();
        assert_eq!(error, McpCredentialError::AuthRequired);
        assert_eq!(error.reason(), "auth_required");
        assert!(
            stored(&secrets, server).await.refresh_failed,
            "the terminal refusal is recorded"
        );

        let error = resolve(&secrets, server).await.unwrap_err();
        assert_eq!(error, McpCredentialError::AuthRequired);
        assert_eq!(
            token_server.requests().len(),
            1,
            "a recorded refusal stops every later call from asking"
        );
    }

    #[tokio::test]
    async fn a_non_terminal_refusal_asks_for_a_sign_in_without_rewriting_the_slot() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![Answer::Refused("invalid_request")]).await;
        let credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() - 10,
        );
        store(&secrets, server, &credential).await;

        let error = resolve(&secrets, server).await.unwrap_err();

        assert_eq!(error, McpCredentialError::AuthRequired);
        let written = stored(&secrets, server).await;
        assert_eq!(written.access_token, "access-1");
        assert!(
            !written.refresh_failed,
            "only a terminal refusal is recorded"
        );
    }

    #[tokio::test]
    async fn a_temporary_failure_falls_back_to_a_token_that_has_not_expired() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![Answer::ServerError]).await;
        let credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() + 30,
        );
        store(&secrets, server, &credential).await;

        let resolved = resolve(&secrets, server).await.unwrap();

        assert_eq!(resolved.token(), Some("access-1"));
        assert_eq!(
            stored(&secrets, server).await.access_token,
            "access-1",
            "a temporary failure writes nothing"
        );
    }

    #[tokio::test]
    async fn a_temporary_failure_with_an_expired_token_is_unreachable() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![Answer::ServerError]).await;
        let credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() - 10,
        );
        store(&secrets, server, &credential).await;

        let error = resolve(&secrets, server).await.unwrap_err();

        assert_eq!(error, McpCredentialError::Unreachable);
        assert_eq!(error.reason(), "unreachable");
    }

    #[tokio::test]
    async fn a_rejected_token_is_renewed_even_before_its_expiry() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![Answer::Bearer {
            access_token: "access-2",
            refresh_token: Some("refresh-2"),
            expires_in: Some(3600),
        }])
        .await;
        let credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() + 3600,
        );
        store(&secrets, server, &credential).await;

        let resolved = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            SecurityPolicy::default(),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(resolved.token(), Some("access-1"));
        assert!(token_server.requests().is_empty());

        let resolved = refresh_after_rejection(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            SecurityPolicy::default(),
            &[],
            &resolved,
        )
        .await
        .unwrap();
        assert_eq!(resolved.token(), Some("access-2"));
        assert_eq!(token_server.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_rejection_without_a_refresh_token_requires_a_new_sign_in() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(Vec::new()).await;
        let mut credential = credential(&format!("{}/token", token_server.base), None);
        credential.refresh_token = None;
        credential.expires_at = Some(now_seconds() + 3600);
        store(&secrets, server, &credential).await;

        let resolved = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            SecurityPolicy::default(),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            refresh_after_rejection(
                &secrets,
                &OAuthClient::new(),
                server,
                acting(),
                None,
                SecurityPolicy::default(),
                &[],
                &resolved,
            )
            .await,
            Err(McpCredentialError::AuthRequired)
        );
        assert!(token_server.requests().is_empty());
    }

    #[tokio::test]
    async fn a_corrupt_slot_fails_before_any_request() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(Vec::new()).await;
        secrets
            .store_mcp_credential(server, Some(acting()), "{\"v\":2,\"access_token\":\"a\"}")
            .await
            .unwrap();

        let error = resolve(&secrets, server).await.unwrap_err();

        assert_eq!(error, McpCredentialError::Corrupt);
        assert_eq!(
            error.reason(),
            "failed",
            "a corrupt slot reads as a failed credential"
        );
        assert!(token_server.requests().is_empty());
    }

    #[tokio::test]
    async fn a_retired_space_slot_is_never_read_and_the_users_own_slot_is_renewed() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let acting = acting();
        let token_server = FakeTokenServer::start(vec![Answer::Bearer {
            access_token: "access-2",
            refresh_token: None,
            expires_in: Some(3600),
        }])
        .await;
        let space_credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() + 3600,
        );
        let mut user_credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() - 10,
        );
        user_credential.access_token = "user-access".to_owned();
        secrets
            .store_stored_mcp_credential(
                server,
                None,
                &StoredMcpCredential::OAuth(space_credential),
            )
            .await
            .unwrap();
        // With only the retired Space slot stored, a call resolves no
        // credential and never contacts the token endpoint.
        let anonymous = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting,
            None,
            SecurityPolicy::default(),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(anonymous.token(), None);
        assert!(token_server.requests().is_empty());

        secrets
            .store_stored_mcp_credential(
                server,
                Some(acting),
                &StoredMcpCredential::OAuth(user_credential),
            )
            .await
            .unwrap();

        let resolved = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting,
            None,
            SecurityPolicy::default(),
            &[],
        )
        .await
        .unwrap();

        assert_eq!(resolved.token(), Some("access-2"));
        assert_eq!(
            secrets
                .stored_mcp_credential(server, Some(acting))
                .await
                .unwrap()
                .unwrap()
                .oauth()
                .unwrap()
                .access_token,
            "access-2",
            "the acting User's own slot is renewed"
        );
        assert_eq!(
            secrets
                .stored_mcp_credential(server, None)
                .await
                .unwrap()
                .unwrap()
                .oauth()
                .unwrap()
                .access_token,
            "access-1",
            "the Space's slot stays untouched"
        );
    }

    #[tokio::test]
    async fn the_client_secret_is_scrubbed_even_when_no_refresh_is_needed() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(Vec::new()).await;
        let mut credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() + 3600,
        );
        credential.auth_method = OAuthTokenAuthMethod::ClientSecretBasic;
        credential.client_source = crate::secrets::OAuthClientSource::Space;
        store(&secrets, server, &credential).await;
        secrets
            .store_mcp_oauth_client_secret(
                server,
                None,
                "client-1",
                OAuthTokenAuthMethod::ClientSecretBasic,
                "client-secret",
            )
            .await
            .unwrap();

        let resolved = resolve(&secrets, server).await.unwrap();

        assert!(
            resolved
                .redactions()
                .iter()
                .any(|value| value == "client-secret"),
            "{:?}",
            resolved.redactions()
        );
    }

    #[tokio::test]
    async fn a_stricter_policy_refuses_the_stored_endpoint() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(Vec::new()).await;
        let credential = credential_at(
            &credential(&format!("{}/token", token_server.base), None),
            now_seconds() - 10,
        );
        store(&secrets, server, &credential).await;
        let security = SecurityPolicy {
            allow_private_endpoints: false,
            ..SecurityPolicy::default()
        };

        let error = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            security,
            &[],
        )
        .await
        .unwrap_err();

        assert_eq!(error, McpCredentialError::Failed);
        assert_eq!(error.reason(), "failed");
        assert!(token_server.requests().is_empty());
    }
    #[tokio::test]
    async fn a_removed_slot_is_not_revived_by_a_late_rejection() {
        use super::refresh_after_rejection;

        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![Answer::Bearer {
            access_token: "access-2",
            refresh_token: Some("refresh-2"),
            expires_in: Some(3600),
        }])
        .await;
        let credential = credential(&format!("{}/token", token_server.base), None);
        store(&secrets, server, &credential).await;
        let resolved = resolve(&secrets, server).await.unwrap();
        secrets.discard_mcp_credential(server, Some(acting())).await;

        let error = refresh_after_rejection(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            SecurityPolicy::default(),
            &[],
            &resolved,
        )
        .await
        .unwrap_err();

        assert_eq!(error, McpCredentialError::AuthRequired);
        assert!(
            secrets
                .stored_mcp_credential(server, Some(acting()))
                .await
                .unwrap()
                .is_none(),
            "a refresh cannot write a credential back after its removal"
        );
        assert!(token_server.requests().is_empty());
    }

    #[tokio::test]
    async fn a_late_rejection_reuses_a_rotation_that_already_landed() {
        use super::refresh_after_rejection;

        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(Vec::new()).await;
        let credential = credential(
            &format!("{}/token", token_server.base),
            Some(now_seconds() + 3600),
        );
        store(&secrets, server, &credential).await;
        let rejected = resolve(&secrets, server).await.unwrap();

        // Another caller already rotated the slot while the 401 travelled.
        let mut rotated = credential;
        rotated.access_token = "access-2".to_owned();
        store(&secrets, server, &rotated).await;

        let refreshed = refresh_after_rejection(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            SecurityPolicy::default(),
            &[],
            &rejected,
        )
        .await
        .unwrap();

        assert_eq!(refreshed.token(), Some("access-2"));
        assert!(
            token_server.requests().is_empty(),
            "a stale rejection must reuse the rotation instead of refreshing again"
        );
    }
    #[tokio::test]
    async fn a_refresh_never_sends_another_clients_secret() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(Vec::new()).await;
        let mut credential = credential(
            &format!("{}/token", token_server.base),
            Some(now_seconds() + 3600),
        );
        credential.client_source = crate::secrets::OAuthClientSource::Space;
        store(&secrets, server, &credential).await;
        // The Space client changed after the envelope was issued: its row now
        // names another identity.
        secrets
            .store_mcp_oauth_client_secret(
                server,
                None,
                "client-2",
                OAuthTokenAuthMethod::ClientSecretBasic,
                "new-secret",
            )
            .await
            .unwrap();
        let rejected = resolve(&secrets, server).await.unwrap();

        let error = refresh_after_rejection(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            SecurityPolicy::default(),
            &[],
            &rejected,
        )
        .await
        .unwrap_err();

        assert_eq!(error, McpCredentialError::Failed);
        assert!(
            token_server.requests().is_empty(),
            "a secret for another client is never sent"
        );
    }

    #[tokio::test]
    async fn an_anonymous_call_still_scrubs_preconfigured_client_secrets() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        secrets
            .store_mcp_oauth_client_secret(
                server,
                None,
                "space-client",
                OAuthTokenAuthMethod::ClientSecretBasic,
                "space-secret",
            )
            .await
            .unwrap();
        let deployment = vec![crate::config::OAuthClientConfig {
            url: "https://mcp.example/mcp".to_owned(),
            client_id: "deploy-client".to_owned(),
            client_secret: Some("deploy-secret".to_owned()),
            auth_method: OAuthTokenAuthMethod::None,
            scopes: None,
            send_resource: true,
        }];

        let resolved = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            SecurityPolicy::default(),
            &deployment,
        )
        .await
        .unwrap();

        assert!(resolved.token().is_none());
        for secret in ["space-secret", "deploy-secret"] {
            assert!(
                resolved.redactions().iter().any(|value| value == secret),
                "an anonymous answer still scrubs {secret}"
            );
        }
    }
    #[tokio::test]
    async fn a_new_sign_in_or_static_replacement_is_not_retried() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(Vec::new()).await;
        let credential = credential(
            &format!("{}/token", token_server.base),
            Some(now_seconds() + 3600),
        );
        store(&secrets, server, &credential).await;
        let rejected = resolve(&secrets, server).await.unwrap();

        // Another sign-in for the same slot is a different authorization.
        let mut other = credential.clone();
        other.authorization = Id::new();
        other.access_token = "other-access".to_owned();
        store(&secrets, server, &other).await;
        assert_eq!(
            refresh_after_rejection(
                &secrets,
                &OAuthClient::new(),
                server,
                acting(),
                None,
                SecurityPolicy::default(),
                &[],
                &rejected,
            )
            .await,
            Err(McpCredentialError::AuthRequired)
        );

        // A pasted token is a different credential kind too.
        secrets
            .store_mcp_credential(server, Some(acting()), "pasted")
            .await
            .unwrap();
        assert_eq!(
            refresh_after_rejection(
                &secrets,
                &OAuthClient::new(),
                server,
                acting(),
                None,
                SecurityPolicy::default(),
                &[],
                &rejected,
            )
            .await,
            Err(McpCredentialError::AuthRequired)
        );
        assert!(token_server.requests().is_empty());
    }
    #[tokio::test]
    async fn a_corrupt_space_client_secret_fails_an_anonymous_call() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        secrets
            .store_raw_mcp_oauth_client_secret(server, None, "not-an-envelope")
            .await
            .unwrap();

        let error = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            SecurityPolicy::default(),
            &[],
        )
        .await
        .unwrap_err();

        // The call never reaches a server with a secret this Space cannot
        // scrub, and the error is the fixed corrupt-credential reason.
        assert_eq!(error, McpCredentialError::Corrupt);
        assert_eq!(error.reason(), "failed");
    }
    #[tokio::test]
    async fn a_first_space_client_keeps_a_dynamic_login_refreshing() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![Answer::Bearer {
            access_token: "access-2",
            refresh_token: Some("refresh-2"),
            expires_in: Some(3600),
        }])
        .await;
        let credential = credential(
            &format!("{}/token", token_server.base),
            Some(now_seconds() + 3600),
        );
        store(&secrets, server, &credential).await;
        // The first Space client arrives after the dynamic registration.
        secrets
            .store_mcp_oauth_client_secret(
                server,
                None,
                "space-client",
                OAuthTokenAuthMethod::ClientSecretBasic,
                "space-secret",
            )
            .await
            .unwrap();
        let stale = resolve(&secrets, server).await.unwrap();

        let renewed = refresh_after_rejection(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            SecurityPolicy::default(),
            &[],
            &stale,
        )
        .await
        .unwrap();

        assert_eq!(renewed.token(), Some("access-2"));
        let requests = token_server.requests();
        assert_eq!(requests.len(), 1);
        let (headers, form) = &requests[0];
        assert!(headers.get("authorization").is_none());
        assert!(
            !form.contains_key("client_secret"),
            "a dynamic client's refresh carries no Space secret"
        );
    }

    #[tokio::test]
    async fn a_first_space_client_keeps_a_deployment_login_refreshing() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![Answer::Bearer {
            access_token: "access-2",
            refresh_token: Some("refresh-2"),
            expires_in: Some(3600),
        }])
        .await;
        let mut credential = credential(
            &format!("{}/token", token_server.base),
            Some(now_seconds() + 3600),
        );
        credential.auth_method = OAuthTokenAuthMethod::ClientSecretBasic;
        credential.client_source = crate::secrets::OAuthClientSource::Deployment;
        store(&secrets, server, &credential).await;
        secrets
            .store_mcp_oauth_client_secret(
                server,
                None,
                "space-client",
                OAuthTokenAuthMethod::ClientSecretBasic,
                "space-secret",
            )
            .await
            .unwrap();
        let deployment = vec![crate::config::OAuthClientConfig {
            url: "https://mcp.example/mcp".to_owned(),
            client_id: "client-1".to_owned(),
            client_secret: Some("deploy-secret".to_owned()),
            auth_method: OAuthTokenAuthMethod::ClientSecretBasic,
            scopes: None,
            send_resource: true,
        }];
        let stale = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            SecurityPolicy::default(),
            &deployment,
        )
        .await
        .unwrap();

        let renewed = refresh_after_rejection(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            None,
            SecurityPolicy::default(),
            &deployment,
            &stale,
        )
        .await
        .unwrap();

        assert_eq!(renewed.token(), Some("access-2"));
        let requests = token_server.requests();
        assert_eq!(requests.len(), 1);
        let (headers, form) = &requests[0];
        assert!(
            !form.contains_key("client_secret"),
            "a Basic client carries no form secret"
        );
        use base64::Engine as _;
        let expected = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("client-1:deploy-secret")
        );
        assert_eq!(
            headers
                .get("authorization")
                .and_then(|value| value.to_str().ok()),
            Some(expected.as_str()),
            "the Deployment client's own secret refreshes its envelope"
        );
        assert!(
            renewed
                .redactions()
                .iter()
                .any(|value| value == "space-secret"),
            "the Space secret configured later is still scrubbed"
        );
    }
    #[tokio::test]
    async fn a_proactive_refresh_scrubs_a_later_space_client_secret() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let token_server = FakeTokenServer::start(vec![Answer::Bearer {
            access_token: "access-2",
            refresh_token: Some("refresh-2"),
            expires_in: Some(3600),
        }])
        .await;
        let credential = credential(
            &format!("{}/token", token_server.base),
            Some(now_seconds() + 10),
        );
        store(&secrets, server, &credential).await;
        secrets
            .store_mcp_oauth_client_secret(
                server,
                None,
                "space-client",
                OAuthTokenAuthMethod::ClientSecretBasic,
                "space-secret",
            )
            .await
            .unwrap();

        let resolved = resolve(&secrets, server).await.unwrap();

        assert_eq!(resolved.token(), Some("access-2"));
        assert!(
            resolved
                .redactions()
                .iter()
                .any(|value| value == "space-secret"),
            "a later Space secret is scrubbed even for a dynamic client"
        );
        let requests = token_server.requests();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0].0.get("authorization").is_none()
                && !requests[0].1.contains_key("client_secret"),
            "the refresh still uses only the dynamic client's authentication"
        );
    }

    #[tokio::test]
    async fn a_corrupt_bot_slot_fails_closed_without_falling_back_to_the_user_slot() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let bot = Id::new();
        secrets
            .store_mcp_credential(server, Some(acting()), "user-token")
            .await
            .unwrap();
        // Plant an OAuth envelope in the Bot's static slot: the Bot slot is
        // corrupt and must refuse the call instead of using the User token.
        let envelope =
            StoredMcpCredential::OAuth(credential("https://auth.example/token", None)).encode();
        secrets
            .put_named_secret(
                &crate::secrets::mcp_bot_name(server, bot),
                envelope.as_bytes(),
            )
            .await
            .unwrap();

        let error = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            Some(bot),
            SecurityPolicy::default(),
            &[],
        )
        .await
        .unwrap_err();

        assert_eq!(error, McpCredentialError::Corrupt);
        assert_eq!(
            secrets
                .stored_mcp_credential(server, Some(acting()))
                .await
                .unwrap()
                .unwrap()
                .bearer(),
            "user-token",
            "the personal slot stays untouched"
        );
    }

    #[tokio::test]
    async fn a_rejected_static_bot_credential_never_retries_or_touches_the_user_slot() {
        let (_directory, secrets) = space().await;
        let server = Id::new();
        let bot = Id::new();
        secrets
            .store_mcp_credential(server, Some(acting()), "personal-token")
            .await
            .unwrap();
        secrets
            .store_bot_mcp_credential(server, bot, "bot-token")
            .await
            .unwrap();
        let stale = resolve_mcp_bearer(
            &secrets,
            &OAuthClient::new(),
            server,
            acting(),
            Some(bot),
            SecurityPolicy::default(),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(stale.token(), Some("bot-token"));

        // Unchanged Bot slot: a static token has nothing to renew.
        assert_eq!(
            refresh_after_rejection(
                &secrets,
                &OAuthClient::new(),
                server,
                acting(),
                Some(bot),
                SecurityPolicy::default(),
                &[],
                &stale,
            )
            .await,
            Err(McpCredentialError::AuthRequired)
        );
        assert_eq!(
            secrets
                .stored_mcp_credential(server, Some(acting()))
                .await
                .unwrap()
                .unwrap()
                .bearer(),
            "personal-token"
        );

        // Concurrently rotated Bot slot: retrying would run under a different
        // credential, and the personal slot must not be touched.
        secrets
            .store_bot_mcp_credential(server, bot, "rotated-bot-token")
            .await
            .unwrap();
        assert_eq!(
            refresh_after_rejection(
                &secrets,
                &OAuthClient::new(),
                server,
                acting(),
                Some(bot),
                SecurityPolicy::default(),
                &[],
                &stale,
            )
            .await,
            Err(McpCredentialError::AuthRequired)
        );
        assert_eq!(
            secrets
                .stored_bot_mcp_credential(server, bot)
                .await
                .unwrap()
                .unwrap()
                .bearer(),
            "rotated-bot-token"
        );
        assert_eq!(
            secrets
                .stored_mcp_credential(server, Some(acting()))
                .await
                .unwrap()
                .unwrap()
                .bearer(),
            "personal-token"
        );

        // Cleared Bot slot: the absent Bot slot must not fall through to the
        // acting User's personal credential.
        secrets.discard_mcp_server(server).await.unwrap();
        secrets
            .store_mcp_credential(server, Some(acting()), "personal-after-clear")
            .await
            .unwrap();
        assert_eq!(
            refresh_after_rejection(
                &secrets,
                &OAuthClient::new(),
                server,
                acting(),
                Some(bot),
                SecurityPolicy::default(),
                &[],
                &stale,
            )
            .await,
            Err(McpCredentialError::AuthRequired)
        );
        assert_eq!(
            secrets
                .stored_mcp_credential(server, Some(acting()))
                .await
                .unwrap()
                .unwrap()
                .bearer(),
            "personal-after-clear"
        );
    }
}
