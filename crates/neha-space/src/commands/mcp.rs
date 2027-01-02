//! The MCP commands: connecting servers, attaching credentials, listing them,
//! and letting a Bot call their tools.
//!
//! A server belongs to the Space or to the User who connected it, and its
//! credential lives in the Vault rather than in the record.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, McpTransport};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use crate::mcp::{McpCredentialError, ResolvedMcpCredential, refresh_after_rejection};
use crate::secrets::Secrets;
use neha_record::state::{McpOAuthClientSource, McpOAuthClientView, McpServerView};

use neha_space_api::responses::{
    BotMcpCredentialResult, BotMcpResult, McpAddResult, McpConnectResult, McpDisconnectResult,
    McpRemoveResult,
};

use super::mcp_discovery::selected_mcp_credential;
use super::remote_mcp_url::{
    MAX_PREVIEW_TEXT_CHARS, check_mcp_allowed_domain, check_url_policy, clean_preview_text,
    discovery_error, preview_url_tools, verify_directory_provenance,
};
use super::{
    McpEnv, Outcome, append_with_secrets, json_error, recorded_outcome, replay_owned, store_error,
};

/// Whether the Space reaches one server with an optional credential.
///
/// The error keeps the three outcomes a listing needs to name: a refused
/// credential, a server the Space cannot reach, and an answer that does not
/// fit the protocol. Its display text is never used as a listing reason.
async fn mcp_reachable(
    url: &str,
    credential: Option<&str>,
    headers: &std::collections::BTreeMap<String, String>,
    security: crate::config::SecurityPolicy,
    check_tools: bool,
) -> Result<(), crate::mcp::McpError> {
    let client = crate::mcp::McpClient::new(url, credential, security)?;
    let mut client = client
        .with_headers(headers)
        .with_timeout(std::time::Duration::from_secs(3));
    // The handshake and the optional tool list share one budget: a slow
    // server cannot spend three seconds per page and hold a Plugins listing.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        client.open().await?;
        // Some servers answer the handshake with a stale bearer and refuse
        // only the tool list. A row that shows a credential as connected must
        // prove the list is authorized too; a resources-only server never
        // declared tools, so it is already reachable.
        if check_tools && client.supports_tools() {
            client.tools().await?;
        }
        Ok::<_, crate::mcp::McpError>(())
    })
    .await
    .map_err(|_| {
        crate::mcp::McpError::Unreachable("the MCP server did not answer in time".to_owned())
    })?
}

/// The fixed reason an HTTP row shows for one failed handshake.
fn mcp_http_failure_reason(error: crate::mcp::McpError) -> String {
    match error {
        crate::mcp::McpError::NotConnected { .. } => "auth_required",
        crate::mcp::McpError::Unreachable(_) => "unreachable",
        crate::mcp::McpError::RateLimited { .. }
        | crate::mcp::McpError::UpstreamUnavailable { .. }
        | crate::mcp::McpError::Protocol(_) => "failed",
    }
    .to_owned()
}

/// Whether the Space could reach one projected server with one credential.
///
/// A historical stdio server is never started: the Space no longer runs one,
/// so it is not reachable. An HTTP server is asked over the network.
async fn mcp_view_reachable(
    context: &McpEnv<'_>,
    server: &McpServerView,
    credential: &str,
) -> bool {
    match server.transport() {
        McpTransport::StreamableHttp => match server.url.as_deref() {
            Some(url) => mcp_reachable(
                url,
                Some(credential),
                &server.headers,
                context.core.config.policy.security.clone(),
                true,
            )
            .await
            .is_ok(),
            None => false,
        },
        McpTransport::Stdio => false,
    }
}

/// Disconnects an MCP server its account added and deletes its stored
/// credentials in the same transaction.
pub(super) async fn mcp_remove(
    context: &McpEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    server: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // A removal changes what the Space holds, so it takes the same lock a
    // library change takes: its read and its append are one decision.
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // A removal deletes approval rules naming the server in the same append, so
    // serialize with rule changes using the same `library` -> `approvals` order
    // as package and Bot deletion.
    let _decisions = context.core.locks.approvals().await;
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
    // A package's server leaves with its package, and that removal clears the
    // credentials, rules, and record together; a direct removal would leave
    // the package holding a server the record no longer has.
    if view.plugin.is_some() {
        return Err(ApiError::forbidden(
            "a package's MCP server is removed by removing its package with plugin_remove",
        ));
    }
    let admin_space = view.scope == neha::record::McpScope::Space && account.is_admin;
    if view.by != account.id && !admin_space {
        return Err(ApiError::forbidden(
            "only the account that connected a server, or the Admin for the Space's, removes it",
        ));
    }
    let secret_write = context
        .secrets
        .provider_keys
        .delete_mcp_server_write(server)
        .map_err(|_| ApiError::internal("cannot remove the MCP credential"))?;
    // Rules that name the removed server, or one of its tools, can never match
    // again: remove them in the same append. A plugin-owned server was refused
    // above, so this is a legacy direct server.
    let rule_drafts = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .rules
            .iter()
            .filter(|rule| rule.server == Some(server))
            .map(|rule| {
                EventDraft::new(
                    EventKind::RuleRemoved,
                    Author::User(account.id),
                    json!({"rule": rule.rule, "bot": rule.bot, "user": account.id}),
                )
                .acting(account.id)
            })
            .collect::<Vec<_>>()
    };
    let mut drafts = Vec::with_capacity(1 + rule_drafts.len());
    drafts.extend(rule_drafts);
    drafts.push(EventDraft::new(
        EventKind::McpServerRemoved,
        Author::User(account.id),
        json!({
            "server": server,
            // A Space server's removal is every member's; a personal one's
            // stays its owner's.
            "scope": view.scope,
        }),
    ));
    let result = serde_json::to_value(McpRemoveResult {
        server,
        name: view.name,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append_with_secrets(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        vec![secret_write],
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

/// Lets a Bot call an MCP server's tools, or stops it.
pub(super) async fn bot_mcp(
    context: &McpEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    server: Id,
    enabled: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Changing which servers a Bot may call is a registry change: its read and
    // its append are one decision under the same lock a library change takes.
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let (server_view, unchanged) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot_view = state
            .bots
            .get(&bot)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        if bot_view.owner != account.id {
            return Err(ApiError::not_found("no such Bot"));
        }
        let server_view = state
            .mcp(server)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such MCP server"))?;
        let visible = match server_view.scope {
            neha::record::McpScope::Space => true,
            neha::record::McpScope::User => server_view.user == Some(account.id),
        };
        if !visible {
            return Err(ApiError::not_found("no such MCP server"));
        }
        let unchanged = bot_view.mcps.contains(&server) == enabled;
        (server_view, unchanged)
    };
    if unchanged {
        let result = serde_json::to_value(BotMcpResult {
            bot,
            server,
            name: server_view.name.clone(),
        })
        .map_err(json_error)?;
        context
            .core
            .store
            .record_command_result(command_id, &fingerprint, account.id, result.clone())
            .await
            .map_err(store_error)?;
        if let Some(outcome) =
            replay_owned(context.core.store, command_id, &fingerprint, account).await?
        {
            return Ok(outcome);
        }
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    let kind = if enabled {
        EventKind::BotMcpEnabled
    } else {
        EventKind::BotMcpDisabled
    };
    let draft = EventDraft::new(
        kind,
        Author::User(account.id),
        json!({"bot": bot, "server": server}),
    );
    let result = serde_json::to_value(BotMcpResult {
        bot,
        server,
        name: server_view.name.clone(),
    })
    .map_err(json_error)?;
    // Turning a server off drops the Bot's credential in the same transaction:
    // a disabled server must not leave an orphan token that would silently
    // revive when the server is enabled again. Enabling a server from off also
    // clears any orphan left by an older build before the credential is used.
    let secret_writes = vec![
        context
            .secrets
            .provider_keys
            .delete_bot_mcp_credential_write(server, bot)
            .map_err(|_| ApiError::internal("cannot remove the Bot's MCP credential"))?,
    ];
    let appended = append_with_secrets(
        context.core.store,
        account.id,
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

/// Whether one server belongs to a built-in personal mailbox Plugin.
fn is_private_mailbox_server(state: &neha_record::state::State, server: &McpServerView) -> bool {
    let Some(plugin_id) = server.plugin else {
        return false;
    };
    let Some(plugin) = state
        .plugins
        .iter()
        .find(|plugin| plugin.plugin == plugin_id)
    else {
        return false;
    };
    matches!(plugin.name.as_str(), "gmail" | "fastmail")
}

/// Checks the Bot, its owner, and the server a Bot credential command targets.
fn checked_bot_credential_target(
    state: &neha_record::state::State,
    account: &Account,
    bot: Id,
    server: Id,
) -> Result<McpServerView, ApiError> {
    let bot_view = state
        .bots
        .get(&bot)
        .ok_or_else(|| ApiError::not_found("no such Bot"))?;
    if bot_view.owner != account.id {
        return Err(ApiError::not_found("no such Bot"));
    }
    if state.primary_bot(account.id) == Some(bot) {
        return Err(ApiError::invalid_argument(
            "the Primary Bot uses each acting User's own credential",
        ));
    }
    let server_view = state
        .mcp(server)
        .cloned()
        .ok_or_else(|| ApiError::not_found("no such MCP server"))?;
    if server_view.scope == neha::record::McpScope::User && server_view.user != Some(account.id) {
        return Err(ApiError::not_found("no such MCP server"));
    }
    if server_view.scope != neha::record::McpScope::Space {
        return Err(ApiError::invalid_argument(
            "a Bot identity belongs to a Space MCP server",
        ));
    }
    if server_view.transport() == McpTransport::Stdio {
        return Err(ApiError::invalid_argument(crate::mcp::STDIO_REFUSAL));
    }
    if !bot_view.mcps.contains(&server) {
        return Err(ApiError::invalid_argument(
            "the Bot does not have this MCP server enabled",
        ));
    }
    if is_private_mailbox_server(state, &server_view) {
        return Err(ApiError::invalid_argument(
            "a personal mailbox plugin keeps the acting User's own sign-in",
        ));
    }
    Ok(server_view)
}

/// Configures one Bot's own static credential for an enabled Space MCP server.
pub(super) async fn bot_mcp_credential_set(
    context: &McpEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    server: Id,
    credential: String,
) -> Result<Outcome, ApiError> {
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
    if credential.trim().is_empty() {
        return Err(ApiError::invalid_argument(
            "a Bot MCP credential needs a token",
        ));
    }
    if !neha::record::McpServerAdded::valid_credential(&credential) {
        return Err(ApiError::invalid_argument(
            "an MCP credential holds only the characters a bearer token takes",
        ));
    }
    let server_view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        checked_bot_credential_target(&state, account, bot, server)?
    };
    let secret_write = context
        .secrets
        .provider_keys
        .seal_bot_mcp_credential_write(server, bot, &credential)
        .map_err(|_| ApiError::internal("cannot store the Bot's MCP credential"))?;
    let draft = EventDraft::new(
        EventKind::McpServerUpdated,
        Author::User(account.id),
        json!({
            "server": server,
            "url": null,
            "credential": true,
            "by": account.id,
            "scope": neha::record::McpScope::Space,
            "bot": bot,
        }),
    )
    .at_version(3);
    let result = serde_json::to_value(BotMcpCredentialResult {
        bot,
        server,
        name: server_view.name,
        configured: true,
    })
    .map_err(json_error)?;
    let appended = append_with_secrets(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        vec![secret_write],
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

/// Clears one Bot's own credential for an enabled Space MCP server.
pub(super) async fn bot_mcp_credential_clear(
    context: &McpEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    server: Id,
) -> Result<Outcome, ApiError> {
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
    let server_view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        checked_bot_credential_target(&state, account, bot, server)?
    };
    let secret_write = context
        .secrets
        .provider_keys
        .delete_bot_mcp_credential_write(server, bot)
        .map_err(|_| ApiError::internal("cannot remove the Bot's MCP credential"))?;
    let draft = EventDraft::new(
        EventKind::McpServerUpdated,
        Author::User(account.id),
        json!({
            "server": server,
            "url": null,
            "credential": false,
            "by": account.id,
            "scope": neha::record::McpScope::Space,
            "bot": bot,
        }),
    )
    .at_version(3);
    let result = serde_json::to_value(BotMcpCredentialResult {
        bot,
        server,
        name: server_view.name,
        configured: false,
    })
    .map_err(json_error)?;
    let appended = append_with_secrets(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        vec![secret_write],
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

/// The fixed answer an `mcp add` without an address gives.
const EMPTY_MCP_ADDRESS: &str =
    "an MCP server's address is required: an https address, or http on the Space's own loopback";

/// Probes one remote Streamable HTTP MCP server URL without recording it.
///
/// Any signed-in member may probe a URL when custom MCP URLs are enabled (or
/// when the URL is verified against the enabled public directory), so personal
/// MCP setup sees the server's name, tools, and sign-in need before adding it.
pub(super) async fn mcp_preview_url(
    context: &McpEnv<'_>,
    account: &Account,
    request: neha::plugin::McpUrlPreviewRequest,
) -> Result<Outcome, ApiError> {
    let deployment = context.plugins.snapshot(context.core.config).await?;
    check_url_policy(&deployment.plugins, request.from_public_directory)?;
    let url = request.url.trim().to_owned();
    let requested_name = match request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        Some(raw) => {
            if !neha::record::McpServerAdded::valid_name(raw) {
                return Err(ApiError::invalid_argument(format!(
                    "an MCP server name is 1 to {} letters, digits, or hyphens",
                    neha::record::MAX_MCP_NAME_BYTES
                )));
            }
            Some(raw.to_owned())
        }
        None => None,
    };
    if !neha::record::McpServerAdded::valid_url(&url) {
        return Err(ApiError::invalid_argument(
            "an MCP server URL uses https:// (or http:// on loopback) with no query or fragment",
        ));
    }
    check_mcp_allowed_domain(&deployment.allowed_mcp_domains, &url)?;
    if !deployment.plugins.allow_custom_mcp_urls {
        verify_directory_provenance(
            context.core.config,
            &deployment.plugins,
            &url,
            &request.headers,
            request.directory_query.as_deref(),
            requested_name.as_deref(),
        )
        .await?;
    }
    let _ = account;
    let details = crate::discovery::read_remote_mcp_details(
        &url,
        &context.core.config.policy.security,
        crate::discovery::DiscoveryOptions {
            allowed_domains: &deployment.allowed_mcp_domains,
            fetch_icon: false,
        },
    )
    .await
    .map_err(discovery_error)?;
    let name = requested_name.unwrap_or(details.name);
    let tool_count = details.tools.len();
    let tools = preview_url_tools(&details.tools);
    let view = neha::plugin::McpUrlPreviewView {
        url,
        name,
        title: details.title,
        description: details.description,
        version: details.version,
        homepage: details.website_url,
        auth_required: details.auth_required,
        tools,
        tool_count,
        resource_name: details
            .resource_name
            .as_deref()
            .and_then(|text| clean_preview_text(text, MAX_PREVIEW_TEXT_CHARS)),
        resource_documentation: details.resource_documentation,
    };
    let result = serde_json::to_value(&view)
        .map_err(|_| ApiError::internal("the MCP URL preview is not serializable"))?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Connects an MCP server for the Space or one User.
pub(super) async fn mcp_add(
    context: &McpEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: neha::surface::McpAdd,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // One Deployment snapshot per command: the custom-URL policy below applies
    // to every remote URL add, whichever account or scope asks.
    let deployment = context.plugins.snapshot(context.core.config).await?;
    let name = arguments.name.trim().to_owned();
    if !neha::record::McpServerAdded::valid_name(&name) {
        return Err(ApiError::invalid_argument(format!(
            "an MCP server name is 1 to {} letters, digits, or hyphens",
            neha::record::MAX_MCP_NAME_BYTES
        )));
    }
    if arguments.probe_only && arguments.url.trim().is_empty() {
        return Err(ApiError::invalid_argument(
            "an MCP probe needs an HTTP server address",
        ));
    }
    // An MCP server is reached over HTTP; an address is never optional.
    if arguments.url.trim().is_empty() {
        return Err(ApiError::invalid_argument(EMPTY_MCP_ADDRESS));
    }
    let url = arguments.url.trim().to_owned();
    if !neha::record::McpServerAdded::valid_url(&url) {
        return Err(ApiError::invalid_argument(
            "an MCP server's address is https, or http on the Space's own loopback",
        ));
    }
    // The record's address rule admits a query string, but the address is where
    // the server answers, and a query a caller wrote may carry a credential.
    // The package loader's endpoint rule refuses one, and this direct path
    // matches it. The answer never repeats the address: it may hold the very
    // token a query was misused to carry.
    if url.contains('?') {
        return Err(ApiError::invalid_argument(
            "an MCP server's address carries no user information, query string, or fragment",
        ));
    }
    // An empty token is no credential: an HTTP probe may still connect
    // anonymously, and a call sends either a bearer or no authorization header.
    let credential = arguments
        .credential
        .filter(|credential| !credential.trim().is_empty());
    let arguments = neha::surface::McpAdd {
        credential,
        ..arguments
    };
    // One rule for every registration: a token holds only what a bearer token
    // takes, so no JSON escaping can hide it from a text search later.
    if let Some(credential) = &arguments.credential
        && !neha::record::McpServerAdded::valid_credential(credential)
    {
        return Err(ApiError::invalid_argument(
            "an MCP credential holds only the characters a bearer token takes",
        ));
    }
    if arguments.probe_only {
        if arguments.scope == neha::record::McpScope::Space && !account.is_admin {
            return Err(ApiError::forbidden(
                "only the Admin connects an MCP server for the Space",
            ));
        }
        // A probe is an outbound request. When the Deployment turns custom
        // URLs off, only a server this account may see under this name and
        // address may be probed: a Space server, or the caller's own personal
        // server. Another member's private server under the same name and
        // address is not an exemption, so guessing its pair triggers no
        // request and answers the same refusal as any unknown address.
        let known_for_probe = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state.mcp_named(&name).is_some_and(|server| {
                server.url.as_deref() == Some(url.as_str())
                    && (server.scope == neha::record::McpScope::Space
                        || server.user == Some(account.id))
            })
        };
        if !deployment.plugins.allow_custom_mcp_urls && !known_for_probe {
            return Err(ApiError::forbidden(
                "this Deployment does not allow probing a custom MCP URL",
            ));
        }
        if !known_for_probe {
            check_mcp_allowed_domain(&deployment.allowed_mcp_domains, &url)?;
        }
        let connection = mcp_reachable(
            &url,
            arguments.credential.as_deref(),
            &std::collections::BTreeMap::new(),
            context.core.config.policy.security.clone(),
            arguments.credential.is_some(),
        )
        .await;
        let connected = connection.is_ok();
        // A public handshake is not enough when the server publishes
        // authorization metadata: its tools still need a bearer, so the caller
        // should sign in instead of registering an unusable anonymous server.
        let oauth = connected
            && arguments.credential.is_none()
            && advertises_authorization(context, &url, &std::collections::BTreeMap::new()).await;
        let reason = connection.err().map(mcp_http_failure_reason);
        return Outcome::read(McpAddResult::Probe {
            connected,
            reason,
            oauth: oauth.then_some(true),
        });
    }
    // A registration changes what the Space holds, so the write path takes the
    // same lock a library change takes. A retry may have finished while this
    // command waited, so ask again under the lock. The read-only probe above
    // never takes it and cannot block a library write while it waits on HTTP.
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let existing = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.mcp_named(&name).cloned()
    };
    // A custom external URL is an Operator policy: when the Deployment turns
    // custom URLs off, no account registers one through this direct path,
    // whether for the Space or personally. Attaching a credential to a server
    // the Space already holds under this exact name and address is not adding
    // a URL and stays available. Only a Space server is exempt here: a personal
    // server is not something this write path may reuse or reveal, even for
    // its owner.
    let attaching_existing_space_server = existing.as_ref().is_some_and(|server| {
        server.scope == neha::record::McpScope::Space && server.url.as_deref() == Some(url.as_str())
    });
    if !deployment.plugins.allow_custom_mcp_urls && !attaching_existing_space_server {
        return Err(ApiError::forbidden(
            "this Deployment does not allow adding a custom MCP URL",
        ));
    }
    if !attaching_existing_space_server {
        check_mcp_allowed_domain(&deployment.allowed_mcp_domains, &url)?;
    }
    // A User who adds an existing Space server with their own credential
    // connects it for themselves; an Admin doing the same still attaches it to
    // their own personal slot. The Space-shared credential slot is retired. It
    // is one server, not a second one, either way.
    if let Some(existing) = existing {
        if existing.scope != neha::record::McpScope::Space {
            return Err(ApiError::invalid_argument(
                "the Space already holds an MCP server under this name",
            ));
        }
        // A historical stdio row has no address to keep: the Space refuses it
        // with the same migration guidance as every other stdio path.
        if existing.transport() == McpTransport::Stdio {
            return Err(ApiError::invalid_argument(crate::mcp::STDIO_REFUSAL));
        }
        if existing.url.as_deref() != Some(url.as_str()) {
            return Err(ApiError::invalid_argument(
                "connecting an existing server keeps the address the Space connected",
            ));
        }
        // The credential is always the caller's personal one, whatever scope
        // the request names: attaching to an existing Space server keeps the
        // server Space-owned and never touches the retired Space slot.
        let user = Some(account.id);
        let Some(credential) = arguments.credential else {
            return Err(ApiError::invalid_argument(
                "connecting a server with your own credential needs one",
            ));
        };
        if !neha::record::McpServerAdded::valid_credential(&credential) {
            return Err(ApiError::invalid_argument(
                "an MCP credential holds only the characters a bearer token takes",
            ));
        }
        let secret_writes = context
            .secrets
            .provider_keys
            .seal_static_mcp_credential_writes(existing.server, user, &credential)
            .map_err(|_| ApiError::internal("cannot store the MCP credential"))?;
        let connected = mcp_view_reachable(context, &existing, &credential).await;
        let draft = EventDraft::new(
            EventKind::McpServerUpdated,
            Author::User(account.id),
            json!({
                "server": existing.server,
                "url": null,
                "credential": true,
                "by": account.id,
                // The event's scope describes the credential change, never the
                // server: a personal credential stays between the User and the
                // Space, even on a Space server.
                "scope": neha::record::McpScope::User,
            }),
        );
        let result = serde_json::to_value(McpAddResult::Server {
            server: existing.server,
            name: existing.name.clone(),
            url: existing.url.clone(),
            // The server stays the Space's, whatever credential this attached.
            scope: neha::record::McpScope::Space,
            // The User whose credential it now holds; the receipt's actor, not
            // this field, decides whose command replays the answer.
            user: Some(account.id),
            by: existing.by,
            connected,
            reason: None,
            oauth: None,
        })
        .map_err(json_error)?;
        let appended = append_with_secrets(
            context.core.store,
            account.id,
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
        return Ok(Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: Vec::new(),
            events: appended.events,
        });
    }
    if arguments.scope == neha::record::McpScope::Space && !account.is_admin {
        return Err(ApiError::forbidden(
            "only the Admin connects an MCP server for the Space",
        ));
    }
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if state.mcps.len() >= neha_record::state::MAX_MCP_SERVERS {
            return Err(ApiError::invalid_argument(format!(
                "a Space connects at most {} MCP servers",
                neha_record::state::MAX_MCP_SERVERS
            )));
        }
    }
    let server = Id::new();
    // The record's `user` owns a personal server; a Space server belongs to no
    // User. The credential slot is always the caller's personal one.
    let record_user = match arguments.scope {
        neha::record::McpScope::Space => None,
        neha::record::McpScope::User => Some(account.id),
    };
    let credential_slot = Some(account.id);
    let secret_writes = match &arguments.credential {
        Some(credential) => context
            .secrets
            .provider_keys
            .seal_static_mcp_credential_writes(server, credential_slot, credential)
            .map_err(|_| ApiError::internal("cannot store the MCP credential"))?,
        None => Vec::new(),
    };
    let connection = mcp_reachable(
        &url,
        arguments.credential.as_deref(),
        &std::collections::BTreeMap::new(),
        context.core.config.policy.security.clone(),
        arguments.credential.is_some(),
    )
    .await;
    let connected = connection.is_ok();
    let reason = connection.err().map(mcp_http_failure_reason);
    let draft = EventDraft::new(
        EventKind::McpServerAdded,
        Author::User(account.id),
        json!({
            "server": server,
            "name": name,
            "url": url,
            "scope": arguments.scope,
            "user": record_user,
            "by": account.id,
        }),
    );
    let result_user =
        if arguments.scope == neha::record::McpScope::User || arguments.credential.is_some() {
            Some(account.id)
        } else {
            None
        };
    let result = serde_json::to_value(McpAddResult::Server {
        server,
        name,
        url: Some(url),
        // Whose server it is, by scope: a Space server belongs to no User.
        scope: arguments.scope,
        // The User whose credential it holds: the account whenever a credential
        // was attached, and always for a personal server. The receipt's actor,
        // not this field, decides whose command replays the answer.
        user: result_user,
        by: account.id,
        connected,
        reason,
        oauth: None,
    })
    .map_err(json_error)?;
    let appended = append_with_secrets(
        context.core.store,
        account.id,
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

/// Which credential slot a call by `reader` would find for one server.
///
/// Only the reader's personal slot is read; the retired Space-shared slot is
/// never reported. The kind names what the Vault holds, not what the scope
/// promises.
async fn mcp_reader_credential_kind(
    secrets: &Secrets,
    server: Id,
    reader: Id,
) -> Result<&'static str, ApiError> {
    let personal = secrets
        .has_mcp_credential(server, Some(reader))
        .await
        .map_err(|_| ApiError::internal("cannot read the MCP credential"))?;
    Ok(if personal { "user" } else { "none" })
}

/// The fixed reason one credential failure shows in a row.
fn credential_reason(error: McpCredentialError) -> &'static str {
    error.reason()
}

/// The credential a call by `reader` would find for one server, which slots
/// hold one, whether the server is reachable with it, and the fixed reason a
/// row shows when it cannot connect.
///
/// A server a User connected is its owner's: any other reader would find no
/// credential at all. A credential that is present but refused, and a server
/// that cannot be reached, are not connected.
/// Checks the credential and reachability of one server against one Deployment
/// snapshot.
async fn mcp_reader_connection_with(
    context: &McpEnv<'_>,
    server: &McpServerView,
    reader: Id,
    deployment: &[crate::config::OAuthClientConfig],
) -> Result<(Option<String>, &'static str, bool, Option<String>), ApiError> {
    let kind =
        mcp_reader_credential_kind(context.secrets.provider_keys, server.server, reader).await?;
    let restricted = matches!(
        (server.scope, server.user),
        (neha::record::McpScope::User, Some(user)) if user != reader
    );
    let resolved = if restricted {
        ResolvedMcpCredential::anonymous()
    } else {
        match selected_mcp_credential(
            context.secrets.provider_keys,
            context.secrets.oauth,
            deployment,
            context.core.config.policy.security.clone(),
            server.server,
            reader,
            None,
        )
        .await
        {
            Ok(resolved) => resolved,
            Err(error) => {
                let reason = credential_reason(error).to_owned();
                return Ok((None, kind, false, Some(reason)));
            }
        }
    };
    if resolved.token().is_none()
        && server.transport() == McpTransport::StreamableHttp
        && crate::mcp::anonymous_requires_sign_in(server, deployment, Some(reader))
    {
        return Ok((None, kind, false, Some("auth_required".to_owned())));
    }
    let connection = match server.transport() {
        // An HTTP server may accept an anonymous handshake. Probe with the
        // credential a call would find, or with none, and reduce every failure
        // to a fixed phrase that cannot echo an address, header, or credential.
        McpTransport::StreamableHttp => match server.url.as_deref() {
            Some(url) => {
                let first = mcp_reachable(
                    url,
                    resolved.token(),
                    &server.headers,
                    context.core.config.policy.security.clone(),
                    resolved.token().is_some(),
                )
                .await;
                match first {
                    Ok(()) => Ok(()),
                    // A live token the server refused may be revoked before
                    // its recorded expiry: refresh once and retry once.
                    Err(crate::mcp::McpError::NotConnected { status: 401 })
                        if resolved.is_oauth() =>
                    {
                        match refresh_after_rejection(
                            context.secrets.provider_keys,
                            context.secrets.oauth,
                            server.server,
                            reader,
                            None,
                            context.core.config.policy.security.clone(),
                            deployment,
                            &resolved,
                        )
                        .await
                        {
                            Ok(refreshed) => mcp_reachable(
                                url,
                                refreshed.token(),
                                &server.headers,
                                context.core.config.policy.security.clone(),
                                refreshed.token().is_some(),
                            )
                            .await
                            .map_err(mcp_http_failure_reason),
                            Err(error) => Err(credential_reason(error).to_owned()),
                        }
                    }
                    Err(error) => Err(mcp_http_failure_reason(error)),
                }
            }
            None => Err("failed".to_owned()),
        },
        // Space no longer runs a stdio server: a historical row is refused with
        // the fixed migration guidance instead of being connected.
        McpTransport::Stdio => Err(crate::mcp::STDIO_REFUSAL.to_owned()),
    };
    let reason = connection.as_ref().err().cloned();
    let found = resolved.token().map(str::to_owned);

    Ok((found, kind, connection.is_ok(), reason))
}

/// Whether a call by `reader` would reach one server the Space holds.
pub(super) async fn mcp_reader_reachable(
    context: &McpEnv<'_>,
    server: Id,
    reader: Id,
) -> Result<bool, ApiError> {
    let view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.mcp(server).cloned()
    };
    let Some(view) = view else {
        return Ok(false);
    };

    let deployment = context.plugins.snapshot(context.core.config).await?;
    Ok(
        mcp_reader_connection_with(context, &view, reader, &deployment.oauth_clients)
            .await?
            .2,
    )
}

/// Whether one HTTP server publishes authorization metadata.
///
/// A server may answer an anonymous handshake and still require a bearer for
/// its tools (Google's Gmail MCP does). Its published protected resource
/// metadata is then the sign that a person must sign in, even though the
/// handshake succeeded. The check sends no credential and reduces every failure
/// to `false`.
async fn advertises_authorization(
    context: &McpEnv<'_>,
    url: &str,
    headers: &std::collections::BTreeMap<String, String>,
) -> bool {
    context
        .secrets
        .oauth
        .advertises_authorization(url, headers)
        .await
}

/// One MCP server as a reader sees it.
#[cfg(test)]
pub(super) async fn mcp_view(
    context: &McpEnv<'_>,
    server: McpServerView,
    reader: Id,
) -> Result<Value, ApiError> {
    let deployment = context.plugins.snapshot(context.core.config).await?;
    let is_admin = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .users
        .get(&reader)
        .is_some_and(neha_record::state::UserView::is_admin);
    mcp_view_with(context, server, reader, is_admin, &deployment.oauth_clients).await
}

/// [`mcp_view`] against one Deployment snapshot.
async fn mcp_view_with(
    context: &McpEnv<'_>,
    server: McpServerView,
    reader: Id,
    is_admin: bool,
    deployment: &[crate::config::OAuthClientConfig],
) -> Result<Value, ApiError> {
    let (_found, kind, connected, reason) =
        mcp_reader_connection_with(context, &server, reader, deployment).await?;
    let by_name = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .users
        .get(&server.by)
        .map(|user| user.display_name.clone())
        .unwrap_or_default();

    let space_oauth_client = space_oauth_client(&server, deployment);
    let oauth_client = effective_oauth_client(&server, deployment, reader);
    let mut row = json!({
        "server": server.server,
        "name": server.name,
        "transport": server.transport(),
        "url": server.url,
        "command": server.command,
        "args": server.args,
        "env": server.env,
        "cwd": server.cwd,
        "data_cwd": server.data_cwd,
        "scope": match server.scope {
            neha::record::McpScope::Space => "space",
            neha::record::McpScope::User => "user",
        },
        "user": server.user,
        "by": server.by,
        "by_name": by_name,
        "credential": kind,
        "connected": connected,
    });
    if let Some(plugin) = server.plugin {
        row["plugin"] = json!(plugin);
    }
    if let Some(client) = oauth_client {
        row["oauth_client"] = json!(client);
    }
    if let Some(client) = space_oauth_client {
        row["space_oauth_client"] = json!(client);
    }
    // An unconnected row answers why, so a client can show the reason instead
    // of only an unconnected server. The field is additive: a connected row
    // carries nothing new.
    if let Some(reason) = reason {
        row["reason"] = json!(reason);
    }
    if is_admin && server.scope == neha::record::McpScope::Space {
        let legacy = context
            .secrets
            .provider_keys
            .has_mcp_credential(server.server, None)
            .await
            .map_err(|_| ApiError::internal("cannot read the MCP credential"))?;
        if legacy {
            row["legacy_space_credential"] = json!(true);
        }
    }

    Ok(row)
}

/// The OAuth client one reader's sign-in would use for one server, without its
/// secret.
///
/// A member's personal override wins over the Space's own client, which wins
/// over the Deployment's, the order a sign-in by that reader resolves in. The
/// returned view carries public metadata only: `has_secret` says whether the
/// Vault or the configuration holds one.
#[must_use]
pub(crate) fn effective_oauth_client(
    server: &McpServerView,
    deployment: &[crate::config::OAuthClientConfig],
    reader: Id,
) -> Option<McpOAuthClientView> {
    if let Some(client) = server.user_oauth_clients.get(&reader) {
        return Some(client.clone());
    }
    space_oauth_client(server, deployment)
}

/// The underlying Space or Deployment OAuth client for one server, without a
/// reader's personal override.
#[must_use]
pub(crate) fn space_oauth_client(
    server: &McpServerView,
    deployment: &[crate::config::OAuthClientConfig],
) -> Option<McpOAuthClientView> {
    if server.oauth_client.is_some() {
        return server.oauth_client.clone();
    }
    let url = server.url.as_deref()?;
    deployment
        .iter()
        .find(|client| client.matches(url))
        .map(|client| McpOAuthClientView {
            client_id: client.client_id.clone(),
            has_secret: client.client_secret.is_some(),
            auth_method: client.auth_method,
            send_resource: client.send_resource,
            scopes: client.scopes.clone(),
            source: McpOAuthClientSource::Deployment,
            generation: None,
        })
}

/// Attaches the signed-in User's own credential to an existing MCP server.
///
/// A Space server takes any signed-in User's personal credential; a server a
/// User connected takes only its owner's, and the Admin has no standing here
/// beyond their own. The credential and its Event commit in one transaction, so
/// a failed append leaves the previous credential untouched.
pub(super) async fn mcp_connect(
    context: &McpEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    server: Id,
    credential: Option<String>,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // A connection changes what the Space holds, so it takes the same lock a
    // library change takes: the checks below and the append are one decision.
    // A retry of this same command may have finished while this one waited, so
    // ask again under the lock.
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // An empty token connects nothing: a call must send a bearer or no request.
    let Some(credential) = credential.filter(|credential| !credential.trim().is_empty()) else {
        return Err(ApiError::invalid_argument(
            "connecting an MCP server needs a credential",
        ));
    };
    // The same rule every registration applies: a token holds only what a
    // bearer token takes.
    if !neha::record::McpServerAdded::valid_credential(&credential) {
        return Err(ApiError::invalid_argument(
            "an MCP credential holds only the characters a bearer token takes",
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
    if existing.scope == neha::record::McpScope::User && existing.user != Some(account.id) {
        return Err(ApiError::forbidden(
            "only the User who connected an MCP server attaches their credential to it",
        ));
    }
    // A historical stdio row holds no address and launches nothing: refuse the
    // credential before anything reaches the Vault or the record.
    if existing.transport() == McpTransport::Stdio {
        return Err(ApiError::invalid_argument(crate::mcp::STDIO_REFUSAL));
    }
    let user = Some(account.id);
    let secret_writes = context
        .secrets
        .provider_keys
        .seal_static_mcp_credential_writes(server, user, &credential)
        .map_err(|_| ApiError::internal("cannot store the MCP credential"))?;
    // A credential that is present but refused is not connected; the answer
    // says what a call would find, the same way `mcp_list` does.
    let connected = mcp_view_reachable(context, &existing, &credential).await;
    let draft = EventDraft::new(
        EventKind::McpServerUpdated,
        Author::User(account.id),
        json!({
            "server": server,
            "url": null,
            "credential": true,
            "by": account.id,
            // The event's scope describes the credential change, not the
            // server: a personal credential's change stays between the member
            // and the Space even when it attaches to the Space's server. The
            // stream only broadcasts a Space-scope update, so the member's
            // attach never reveals who made it.
            "scope": neha::record::McpScope::User,
        }),
    );
    let result = serde_json::to_value(McpConnectResult {
        server,
        connected,
        // The command's owner, not the server's: a recorded answer is replayed
        // only to the account whose command it was.
        user: account.id,
        name: None,
        url: None,
        scope: None,
        by: None,
        // The credential this attached is the caller's personal one, whatever
        // the server's scope: the server keeps its own scope untouched.
        credential: Some("user".to_owned()),
    })
    .map_err(json_error)?;
    let appended = append_with_secrets(
        context.core.store,
        account.id,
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

/// Removes one MCP server credential slot: the caller's personal slot, or the
/// retired Space-shared slot when an Admin clears it.
///
/// The server and its Bot enablement stay. The credential removal and the
/// update event commit atomically, and a call with no stored credential still
/// succeeds so disconnecting is idempotent.
pub(super) async fn mcp_disconnect(
    context: &McpEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    server: Id,
    clear_legacy_space: bool,
) -> Result<Outcome, ApiError> {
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
    let visible = match existing.scope {
        neha::record::McpScope::Space => true,
        neha::record::McpScope::User => existing.user == Some(account.id),
    };
    if !clear_legacy_space && !visible {
        return Err(ApiError::forbidden(
            "only the User who connected an MCP server disconnects it",
        ));
    }
    if clear_legacy_space && (!account.is_admin || existing.scope != neha::record::McpScope::Space)
    {
        return Err(ApiError::forbidden(
            "only the Admin clears a Space server's legacy shared credential",
        ));
    }
    let (slot, event_scope) = if clear_legacy_space {
        (None, neha::record::McpScope::Space)
    } else {
        (Some(account.id), neha::record::McpScope::User)
    };
    let secret_writes = context
        .secrets
        .provider_keys
        .delete_mcp_credential_writes(server, slot)
        .map_err(|_| ApiError::internal("cannot remove the MCP credential"))?;
    let draft = EventDraft::new(
        EventKind::McpServerUpdated,
        Author::User(account.id),
        json!({
            "server": server,
            "url": null,
            "credential": false,
            "by": account.id,
            "scope": event_scope,
        }),
    );
    let result = serde_json::to_value(McpDisconnectResult {
        server,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append_with_secrets(
        context.core.store,
        account.id,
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

/// Lists the MCP servers one account can see, with the reachability a call
/// would find.
pub(super) async fn mcp_list(context: &McpEnv<'_>, account: &Account) -> Result<Outcome, ApiError> {
    let servers: Vec<neha_record::state::McpServerView> = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .mcps
            .iter()
            .filter(|server| match server.scope {
                neha::record::McpScope::Space => true,
                neha::record::McpScope::User => server.user == Some(account.id),
            })
            .cloned()
            .collect()
    };
    let deployment = context.plugins.snapshot(context.core.config).await?;
    let views = futures_util::future::join_all(servers.into_iter().map(|server| {
        mcp_view_with(
            context,
            server,
            account.id,
            account.is_admin,
            &deployment.oauth_clients,
        )
    }))
    .await;
    let servers = views.into_iter().collect::<Result<Vec<_>, ApiError>>()?;
    Ok(Outcome {
        committed: None,
        result: Value::Array(servers),
        queued: Vec::new(),
        events: Vec::new(),
    })
}
