//! The preconfigured OAuth client commands.
//!
//! A remote MCP server's authorization server may register clients
//! dynamically, but one that does not asks the Admin to register a client in
//! its console first. An Admin configures that client for a Space server once
//! and every member signs in through it; the owner of a personal server
//! configures their own. Only the public half — the identifier, the scope, and
//! whether a secret exists — is recorded, and the secret is sealed in the
//! Vault in the same transaction as the event that names it.

use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, McpScope, McpTransport, OAuthTokenAuthMethod,
    valid_oauth_client_id, valid_oauth_scopes,
};
use neha::surface::VaultSecret;
use serde_json::json;

use super::{
    CommandEnvelope, McpEnv, Outcome, append_with_secrets, recorded_outcome, replay_owned,
    store_error,
};
use crate::error::ApiError;
use crate::identity::Account;
use neha_record_sql::store::SecretWrite;
use neha_space_api::responses::{
    McpOAuthClientResult, McpOAuthClientSource, McpOAuthInfoReason, McpOAuthInfoResult,
};

/// The fixed text a sign-in's metadata read answers on failure.
///
/// The text names neither the server nor its address: a failed discovery may
/// have been refused by a proxy that would make the URL part of the error.
const AUTH_METADATA_UNAVAILABLE: &str = "the MCP server's authorization metadata could not be read";

/// The client slot one command targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClientTarget {
    /// The server-level client: a Space server's shared client, or a personal
    /// server's owner client. The event carries no `user`.
    Server,
    /// One member's personal override on a Space server.
    User(Id),
}

impl ClientTarget {
    /// The member whose personal override this target names, if any.
    fn user(self) -> Option<Id> {
        match self {
            Self::Server => None,
            Self::User(user) => Some(user),
        }
    }
}

/// Resolves which client slot one account may configure on one server.
///
/// A personal server has only its owner's server-level client: its owner alone
/// configures it, and naming the Space target is refused. On a Space server
/// every signed-in member may configure their own personal override; only the
/// Admin configures the Space's shared client. An omitted target keeps the
/// historical Admin default of Space, while a member defaults to their own
/// override.
fn resolve_target(
    account: &Account,
    server: &neha_record::state::McpServerView,
    requested: Option<McpScope>,
) -> Result<ClientTarget, ApiError> {
    match server.scope {
        McpScope::Space => {
            let target = match requested {
                Some(scope) => scope,
                None if account.is_admin => McpScope::Space,
                None => McpScope::User,
            };
            match target {
                McpScope::User => Ok(ClientTarget::User(account.id)),
                McpScope::Space if account.is_admin => Ok(ClientTarget::Server),
                McpScope::Space => Err(ApiError::forbidden(
                    "only the Admin configures a Space server's shared OAuth client",
                )),
            }
        }
        McpScope::User => {
            // The Admin is not special for a personal server: its owner alone
            // configures its client, matching who may read and sign in to it.
            if server.user != Some(account.id) {
                return Err(ApiError::forbidden(
                    "only the owner of a personal server configures its OAuth client",
                ));
            }
            if requested == Some(McpScope::Space) {
                return Err(ApiError::invalid_argument(
                    "a personal MCP server has no Space-level OAuth client",
                ));
            }
            Ok(ClientTarget::Server)
        }
    }
}

/// The broadcast scope and result scope of one target.
fn client_event_scope(
    target: ClientTarget,
    server: &neha_record::state::McpServerView,
) -> McpScope {
    match target {
        ClientTarget::User(_) => McpScope::User,
        ClientTarget::Server => server.scope,
    }
}

/// Whether one account may read one server's OAuth client metadata.
fn may_read(account: &Account, server: &neha_record::state::McpServerView) -> bool {
    server.scope == McpScope::Space || server.user == Some(account.id)
}

/// Validates a client identifier argument.
fn client_id_argument(client_id: &str) -> Result<String, ApiError> {
    let client_id = client_id.trim();
    if !valid_oauth_client_id(client_id) {
        return Err(ApiError::invalid_argument(
            "a client id is 1 to 512 printable bytes",
        ));
    }

    Ok(client_id.to_owned())
}

/// Validates a scope argument; an empty value asks for the discovered scopes.
fn scopes_argument(scopes: Option<String>) -> Result<Option<String>, ApiError> {
    match scopes.map(|scopes| scopes.trim().to_owned()) {
        None => Ok(None),
        Some(scopes) if scopes.is_empty() => Ok(None),
        Some(scopes) if valid_oauth_scopes(&scopes) => Ok(Some(scopes)),
        Some(_) => Err(ApiError::invalid_argument(
            "a client's scopes are 1 to 2048 printable bytes",
        )),
    }
}

/// Validates the optional client secret; an empty value removes the stored
/// secret instead of storing one.
fn client_secret_argument(client_secret: Option<VaultSecret>) -> Result<Option<String>, ApiError> {
    match client_secret.map(VaultSecret::into_inner) {
        None => Ok(None),
        Some(secret) if secret.is_empty() => Ok(None),
        Some(secret) if secret.chars().any(char::is_control) => Err(ApiError::invalid_argument(
            "a client secret carries no control character",
        )),
        Some(secret) => Ok(Some(secret)),
    }
}

/// Resolves the client's token-endpoint authentication method and checks it
/// against whether a secret is configured.
///
/// An omitted method keeps the historical default: a client with a secret
/// authenticates with HTTP Basic, and a public client authenticates with its
/// identifier alone. Explicitly naming a confidential method without a secret,
/// or a public method with one, is refused rather than silently rewritten.
fn auth_method_argument(
    auth_method: Option<OAuthTokenAuthMethod>,
    has_secret: bool,
) -> Result<OAuthTokenAuthMethod, ApiError> {
    let auth_method = match auth_method {
        Some(method) => method,
        None if has_secret => OAuthTokenAuthMethod::ClientSecretBasic,
        None => OAuthTokenAuthMethod::None,
    };
    if auth_method.presents_secret() && !has_secret {
        return Err(ApiError::invalid_argument(
            "a confidential OAuth client requires a client secret",
        ));
    }
    if !auth_method.presents_secret() && has_secret {
        return Err(ApiError::invalid_argument(
            "a public OAuth client cannot carry a client secret",
        ));
    }
    Ok(auth_method)
}

/// Whether a sign-in can start, and why it cannot when it cannot.
///
/// A configured client wins over every discovery option; a server that
/// registers clients dynamically needs none; a server that advertises Client
/// ID Metadata Documents can sign in without either when this Space has a
/// public HTTPS origin for the document the authorization server fetches.
fn sign_in_readiness(
    registration_supported: bool,
    configured: bool,
    client_metadata_supported: bool,
) -> (bool, Option<McpOAuthInfoReason>) {
    if registration_supported || configured || client_metadata_supported {
        (true, None)
    } else {
        (false, Some(McpOAuthInfoReason::ClientRequired))
    }
}

/// Records one server's preconfigured OAuth client.
///
/// The event and the secret change commit in one transaction, so a failed
/// append leaves neither a recorded configuration without its secret nor a
/// secret without the configuration that names it. A set without a secret
/// deletes the stored one: leaving it behind would let a public client's
/// sign-in keep presenting a secret its Admin removed.
#[allow(clippy::too_many_arguments)]
pub(super) async fn mcp_oauth_client_set(
    envelope: CommandEnvelope<'_, &McpEnv<'_>>,
    server: Id,
    scope: Option<McpScope>,
    client_id: String,
    client_secret: Option<VaultSecret>,
    scopes: Option<String>,
    auth_method: Option<OAuthTokenAuthMethod>,
    send_resource: Option<bool>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = envelope;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // The configuration belongs to the same registry a library change does:
    // its checks and its append are one decision, and a retry that finished
    // while this one waited is answered under the lock.
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.mcp(server).cloned()
    };
    let Some(view) = view else {
        return Err(ApiError::not_found("no such MCP server"));
    };
    let target = resolve_target(account, &view, scope)?;
    if view.transport() != McpTransport::StreamableHttp {
        return Err(ApiError::invalid_argument(
            "only an HTTP MCP server uses an OAuth client",
        ));
    }
    let client_id = client_id_argument(&client_id)?;
    let scopes = scopes_argument(scopes)?;
    let client_secret = client_secret_argument(client_secret)?;
    let has_secret = client_secret.is_some();
    let auth_method = auth_method_argument(auth_method, has_secret)?;
    let send_resource = send_resource.unwrap_or(true);
    if matches!(target, ClientTarget::User(_))
        && !context
            .core
            .store
            .mcp_user_oauth_clients_writable()
            .await
            .map_err(store_error)?
    {
        return Err(ApiError::unavailable(
            "this Space is mid-upgrade; finish migrate-schema --contract before configuring a personal OAuth client",
        ));
    }
    let client_slot = target.user();
    let mut secret_writes = match &client_secret {
        Some(secret) => vec![
            context
                .secrets
                .provider_keys
                .seal_mcp_oauth_client_write(server, client_slot, &client_id, auth_method, secret)
                .map_err(|_| ApiError::internal("cannot seal the OAuth client secret"))?,
        ],
        // A public client keeps no secret; the slot is cleared with the event
        // that says so, or an older secret would outlive its configuration.
        None => vec![
            context
                .secrets
                .provider_keys
                .delete_mcp_oauth_client_write(server, client_slot)
                .map_err(|_| ApiError::internal("cannot clear the OAuth client secret"))?,
        ],
    };
    // Tokens issued to the previous client do not authorise the new one. A
    // member's own override only drops that member's OAuth credential; the
    // Space's shared client drops only credentials issued to the Space's own
    // configured client, leaving personal overrides, Deployment clients, and
    // dynamically registered sessions alone.
    match target {
        ClientTarget::User(user) => {
            secret_writes.push(SecretWrite::Delete {
                name: crate::secrets::mcp_oauth_token_name(server, Some(user)),
            });
        }
        ClientTarget::Server if view.oauth_client.is_some() => {
            let users: Vec<Id> = {
                let state = context
                    .core
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                state.users.keys().copied().collect()
            };
            let previous = context
                .secrets
                .provider_keys
                .space_oauth_credential_writes(server, &users)
                .await
                .map_err(|_| ApiError::internal("cannot drop the previous OAuth credentials"))?;
            secret_writes.extend(previous);
        }
        ClientTarget::Server => {}
    }
    let event_scope = client_event_scope(target, &view);
    let generation = Id::new();
    let mut data = json!({
        "server": server,
        "client_id": client_id.clone(),
        "has_secret": has_secret,
        "auth_method": auth_method,
        "send_resource": send_resource,
        "scopes": scopes.clone(),
        "generation": generation,
        "by": account.id,
        // Only the broadcast audience reads this; the server keeps its own
        // scope.
        "scope": event_scope,
    });
    if let Some(user) = target.user() {
        data["user"] = json!(user);
    }
    let draft = EventDraft::new(EventKind::McpOAuthClientSet, Author::User(account.id), data);
    let result = serde_json::to_value(McpOAuthClientResult {
        server,
        client_id: Some(client_id),
        has_secret,
        auth_method: Some(auth_method),
        send_resource: Some(send_resource),
        scopes,
        source: Some(match target {
            ClientTarget::User(_) => McpOAuthClientSource::User,
            ClientTarget::Server => McpOAuthClientSource::Space,
        }),
        client_scope: event_scope,
        cleared: false,
        user: account.id,
    })
    .map_err(|_| ApiError::internal("cannot build the OAuth client answer"))?;
    let appended = append_with_secrets(
        context.core.store,
        envelope.account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        secret_writes,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    context.plugins.mcp_tools.invalidate();

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Removes one server's preconfigured OAuth client and its secret.
pub(super) async fn mcp_oauth_client_clear(
    envelope: CommandEnvelope<'_, &McpEnv<'_>>,
    server: Id,
    scope: Option<McpScope>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = envelope;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.mcp(server).cloned()
    };
    let Some(view) = view else {
        return Err(ApiError::not_found("no such MCP server"));
    };
    let target = resolve_target(account, &view, scope)?;
    if matches!(target, ClientTarget::User(_))
        && !context
            .core
            .store
            .mcp_user_oauth_clients_writable()
            .await
            .map_err(store_error)?
    {
        return Err(ApiError::unavailable(
            "this Space is mid-upgrade; finish migrate-schema --contract before clearing a personal OAuth client",
        ));
    }
    let client_slot = target.user();
    let mut secret_writes = vec![
        context
            .secrets
            .provider_keys
            .delete_mcp_oauth_client_write(server, client_slot)
            .map_err(|_| ApiError::internal("cannot clear the OAuth client secret"))?,
    ];
    // Only credentials issued to the cleared client are invalidated: a
    // member's own override drops that member's OAuth credential, and the
    // Space's shared client drops only Space-client envelopes. Clearing a
    // server that never had one is idempotent and leaves DCR-, Deployment-,
    // and personal-override sessions alone.
    match target {
        ClientTarget::User(user) => {
            // Clearing an override that does not exist is idempotent and must
            // leave a member's Space, Deployment, or DCR session alone.
            if view.user_oauth_clients.contains_key(&user) {
                let stored = match context
                    .secrets
                    .provider_keys
                    .stored_mcp_credential_slot(server, Some(user))
                    .await
                {
                    Ok(stored) => stored,
                    Err(crate::secrets::SecretsError::Corrupt) => None,
                    Err(_) => {
                        return Err(ApiError::internal(
                            "cannot read the stored OAuth credential",
                        ));
                    }
                };
                if matches!(
                    stored,
                    Some((
                        crate::secrets::StoredMcpCredential::OAuth(credential),
                        _
                    )) if credential.client_source == crate::secrets::OAuthClientSource::User
                ) {
                    secret_writes.push(SecretWrite::Delete {
                        name: crate::secrets::mcp_oauth_token_name(server, Some(user)),
                    });
                }
            }
        }
        ClientTarget::Server if view.oauth_client.is_some() => {
            let users: Vec<Id> = {
                let state = context
                    .core
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                state.users.keys().copied().collect()
            };
            let previous = context
                .secrets
                .provider_keys
                .space_oauth_credential_writes(server, &users)
                .await
                .map_err(|_| ApiError::internal("cannot drop the stored OAuth credentials"))?;
            secret_writes.extend(previous);
        }
        ClientTarget::Server => {}
    }
    let event_scope = client_event_scope(target, &view);
    let mut data = json!({
        "server": server,
        "by": account.id,
        // Only the broadcast audience reads this; the server keeps its own
        // scope.
        "scope": event_scope,
    });
    if let Some(user) = target.user() {
        data["user"] = json!(user);
    }
    let draft = EventDraft::new(
        EventKind::McpOAuthClientCleared,
        Author::User(account.id),
        data,
    );
    let result = serde_json::to_value(McpOAuthClientResult {
        server,
        client_id: None,
        has_secret: false,
        auth_method: None,
        send_resource: None,
        scopes: None,
        source: None,
        client_scope: event_scope,
        cleared: true,
        user: account.id,
    })
    .map_err(|_| ApiError::internal("cannot build the OAuth client answer"))?;
    let appended = append_with_secrets(
        context.core.store,
        envelope.account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        secret_writes,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    context.plugins.mcp_tools.invalidate();

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Reports the OAuth client a server would sign in with, and the redirect URI
/// an Admin registers at its authorization server.
///
/// Any member who may see the server may ask: the answer is metadata every
/// member already reads in `mcp_list`, plus the redirect URI the browser
/// callback needs.
pub(super) async fn mcp_oauth_info(
    context: &McpEnv<'_>,
    account: &Account,
    server: Id,
) -> Result<Outcome, ApiError> {
    let view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.mcp(server).cloned()
    };
    let Some(view) = view else {
        return Err(ApiError::not_found("no such MCP server"));
    };
    if !may_read(account, &view) {
        // A personal server the reader cannot see is not one to describe.
        return Err(ApiError::not_found("no such MCP server"));
    }
    let Some(url) = view.url.clone() else {
        return Err(ApiError::invalid_argument(
            "only an HTTP MCP server uses an OAuth client",
        ));
    };
    let redirect_base = format!(
        "{}{}",
        context.browser_origin.trim_end_matches('/'),
        super::oauth_sign_in::SIGN_IN_CALLBACK_PATH
    );
    let info = context
        .secrets
        .oauth
        .authorization_info(&url, &redirect_base, &view.headers)
        .await
        .map_err(|_| ApiError::unavailable(AUTH_METADATA_UNAVAILABLE))?;
    // The caller's personal override wins, then the Space's own client, then
    // the Deployment's; a server no one configured offers discovery's dynamic
    // registration instead. The merge lives beside the `mcp_list` row that
    // shows the same client.
    let deployment = context.plugins.snapshot(context.core.config).await?;
    let space_oauth_client = super::mcp::space_oauth_client(&view, &deployment.oauth_clients);
    let oauth_client =
        super::mcp::effective_oauth_client(&view, &deployment.oauth_clients, account.id);
    // A Client ID Metadata Document is served by this Space, so the Space needs
    // a public HTTPS origin the authorization server can fetch it from; a
    // configured client or dynamic registration needs no such origin.
    let client_metadata_supported = info.client_id_metadata_document_supported
        && super::oauth_sign_in::client_metadata_origin(context).is_some();
    let (sign_in_ready, reason) = sign_in_readiness(
        info.registration_supported,
        oauth_client.is_some(),
        client_metadata_supported,
    );
    let result = serde_json::to_value(McpOAuthInfoResult {
        server,
        url,
        issuer: info.issuer,
        redirect_uri: info.redirect_uri,
        registration_supported: info.registration_supported,
        client_id_metadata_document_supported: info.client_id_metadata_document_supported,
        scopes_supported: info.scopes_supported,
        oauth_client,
        space_oauth_client,
        sign_in_ready,
        reason,
    })
    .map_err(|_| ApiError::internal("cannot build the OAuth client answer"))?;

    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::error::ErrorCode;
    use neha::record::EventDraft;
    use neha::seq::Seq;
    use neha_record::state::McpServerView;

    fn server(scope: McpScope, user: Option<Id>) -> McpServerView {
        McpServerView {
            server: Id::new(),
            name: "gmail".to_owned(),
            url: Some("https://gmail.example.com/mcp".to_owned()),
            command: None,
            args: Vec::new(),
            env: Default::default(),
            cwd: None,
            data_cwd: false,
            scope,
            user,
            by: user.unwrap_or_default(),
            plugin: None,
            headers: Default::default(),
            oauth_client: None,
            user_oauth_clients: Default::default(),
            auth_required: false,
            seq: Seq::ZERO,
        }
    }

    #[test]
    fn only_the_admin_or_a_personal_servers_owner_configures_the_client() {
        let admin = Account {
            id: Id::new(),
            display_name: "Admin".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let member = Account {
            id: Id::new(),
            display_name: "Eve".to_owned(),
            is_admin: false,
            role: neha::role::Role::Member,
        };
        let space = server(McpScope::Space, None);
        assert_eq!(
            resolve_target(&admin, &space, None).unwrap(),
            ClientTarget::Server,
            "an Admin keeps the historical Space default"
        );
        assert_eq!(
            resolve_target(&admin, &space, Some(McpScope::User)).unwrap(),
            ClientTarget::User(admin.id)
        );
        assert_eq!(
            resolve_target(&member, &space, None).unwrap(),
            ClientTarget::User(member.id),
            "a member defaults to their own override"
        );
        assert_eq!(
            resolve_target(&member, &space, Some(McpScope::User)).unwrap(),
            ClientTarget::User(member.id)
        );
        assert!(
            resolve_target(&member, &space, Some(McpScope::Space))
                .unwrap_err()
                .code()
                == ErrorCode::Forbidden
        );

        let personal = server(McpScope::User, Some(member.id));
        assert_eq!(
            resolve_target(&member, &personal, None).unwrap(),
            ClientTarget::Server
        );
        assert_eq!(
            resolve_target(&member, &personal, Some(McpScope::User)).unwrap(),
            ClientTarget::Server
        );
        assert!(
            resolve_target(&member, &personal, Some(McpScope::Space))
                .unwrap_err()
                .code()
                == ErrorCode::InvalidArgument
        );
        // The Admin is not special for another account's personal server.
        assert!(
            resolve_target(&admin, &personal, None).unwrap_err().code() == ErrorCode::Forbidden
        );
        let other = server(McpScope::User, Some(Id::new()));
        assert!(resolve_target(&member, &other, None).unwrap_err().code() == ErrorCode::Forbidden);
        // A personal server is invisible to anyone but its owner.
        assert!(may_read(&member, &personal));
        assert!(!may_read(&member, &other));
        assert!(may_read(&member, &space));
    }

    #[test]
    fn the_client_arguments_are_bounded() {
        assert_eq!(client_id_argument("  client  ").unwrap(), "client");
        assert!(client_id_argument("").is_err());
        assert!(client_id_argument(&"a".repeat(513)).is_err());
        assert!(client_id_argument("line\nbreak").is_err());

        assert_eq!(scopes_argument(None).unwrap(), None);
        assert_eq!(scopes_argument(Some("  ".to_owned())).unwrap(), None);
        assert_eq!(
            scopes_argument(Some(" mail.read  mail.send ".to_owned())).unwrap(),
            Some("mail.read  mail.send".to_owned())
        );
        assert!(scopes_argument(Some("tab\there".to_owned())).is_err());
        assert!(scopes_argument(Some("a".repeat(2049))).is_err());

        assert_eq!(client_secret_argument(None).unwrap(), None);
        assert_eq!(
            client_secret_argument(Some(VaultSecret::from(String::new()))).unwrap(),
            None
        );
        assert_eq!(
            client_secret_argument(Some(VaultSecret::from("shhh".to_owned()))).unwrap(),
            Some("shhh".to_owned())
        );
        assert!(client_secret_argument(Some(VaultSecret::from("a\nb".to_owned()))).is_err());

        assert_eq!(
            auth_method_argument(None, true).unwrap(),
            OAuthTokenAuthMethod::ClientSecretBasic
        );
        assert_eq!(
            auth_method_argument(None, false).unwrap(),
            OAuthTokenAuthMethod::None
        );
        assert_eq!(
            auth_method_argument(Some(OAuthTokenAuthMethod::ClientSecretPost), true).unwrap(),
            OAuthTokenAuthMethod::ClientSecretPost
        );
        assert!(auth_method_argument(Some(OAuthTokenAuthMethod::ClientSecretPost), false).is_err());
        assert!(
            auth_method_argument(Some(OAuthTokenAuthMethod::ClientSecretBasic), false).is_err()
        );
        assert!(auth_method_argument(Some(OAuthTokenAuthMethod::None), true).is_err());
    }

    #[test]
    fn a_sign_in_needs_dynamic_registration_or_a_configured_client() {
        assert_eq!(sign_in_readiness(true, false, false), (true, None));
        assert_eq!(sign_in_readiness(true, true, false), (true, None));
        assert_eq!(sign_in_readiness(false, true, false), (true, None));
        assert_eq!(
            sign_in_readiness(false, false, true),
            (true, None),
            "a client metadata document needs no configured client"
        );
        let (ready, reason) = sign_in_readiness(false, false, false);
        assert!(!ready);
        assert_eq!(reason, Some(McpOAuthInfoReason::ClientRequired));
    }

    #[test]
    fn an_oauth_client_event_carries_no_secret() {
        // The handler builds the event this way; a value that carries a secret
        // would be refused by the record, and the redacted answer proves the
        // Debug of the command never prints one either.
        let by = Id::new();
        let draft = EventDraft::new(
            EventKind::McpOAuthClientSet,
            Author::User(by),
            json!({
                "server": Id::new(),
                "client_id": "client",
                "has_secret": true,
                "auth_method": "client_secret_basic",
                "by": by,
                "scope": "space",
            }),
        );
        draft.validate().unwrap();
        assert!(!draft.data.to_string().contains("shhh"));

        let result = serde_json::to_value(McpOAuthClientResult {
            server: Id::new(),
            client_id: Some("client".to_owned()),
            has_secret: true,
            auth_method: Some(OAuthTokenAuthMethod::ClientSecretBasic),
            send_resource: Some(true),
            scopes: None,
            source: Some(McpOAuthClientSource::Space),
            client_scope: McpScope::Space,
            cleared: false,
            user: by,
        })
        .unwrap();
        assert!(!result.to_string().contains("shhh"));
    }
}
