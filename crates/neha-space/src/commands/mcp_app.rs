//! The command surface's relay between one app Card and its MCP server.
//!
//! The Card the Message recorded names the server; the client never names one
//! itself. A call uses the acting reader's credential, or the Bot identity of
//! the Bot that authored the Card when that Bot still holds the server and the
//! reader may post in the conversation, never the Account that sent the
//! Message. The relay writes no record: a tool call's effect is the server's,
//! and a resource read is a read.
//!
//! Nothing here logs, echoes, or records a URL, a configured header, or a
//! credential. A transport failure becomes one fixed sentence, a destructive
//! call waits for the reader to confirm it, and a server's answer is redacted
//! with the credential the call used before it reaches the client.

use neha::id::Id;
use neha::record::{APP_CARD_KIND, Author, McpScope, McpTransport};
use neha::surface::{McpAppCall, McpAppResource};
use serde_json::Value;

use crate::error::ApiError;
use crate::identity::Account;
use crate::mcp::{
    MAX_UI_RESOURCE_URI, McpAnswer, McpClient, McpCredentialError, McpError, McpResource,
    ResolvedMcpCredential, refresh_after_rejection,
};
use neha_record::state::McpServerView;
use neha_space_api::responses::{
    McpAppAuthStatus, McpAppCallResult, McpAppConfirmationStatus, McpAppOkStatus,
    McpAppResourceContents, McpAppResourceResult, McpResourceContent,
};

use super::mcp_discovery::{
    CachedTool, CommandMcp, McpDiscoveryFailure, cached_tool, discover_server_tools,
    selected_mcp_credential, server_secret_set,
};
use super::{McpEnv, Outcome, ensure_result_size, json_error};

/// The fixed answer a relayed request gives when its server cannot be reached.
///
/// It names no address, header, or credential: those never leave the Space.
const MCP_APP_UNAVAILABLE: &str = "the MCP server did not answer";

/// The fixed answer a relayed call gives when its answer hides the credential.
const MCP_APP_CREDENTIAL_REFUSAL: &str = "the MCP server's answer carried its credential";

/// The longest description a destructive call shows before it is confirmed.
const MAX_CONFIRMATION_DESCRIPTION_BYTES: usize = 1024;

/// The largest argument document an app may send one tool.
const MAX_APP_ARGUMENT_BYTES: usize = 64 * 1024;

/// Why one relayed request could not complete.
enum RelayFailure {
    /// The server refused the bearer; a refresh may fix it.
    AuthRequired,
    /// The server refused the caller's authority; a refresh cannot fix it.
    Forbidden,
    /// The server is unreachable, refuses its transport, or broke the protocol.
    Unavailable,
}

/// The tools a relayed request may use, or the sign-in it needs first.
enum AppTools {
    /// The caller's discovery found the server's declarations.
    ///
    /// `credential` is the one that discovery used, so the relayed call and
    /// the redaction of its answer share it: a Vault write in between cannot
    /// make the server answer with a token the redaction does not know.
    Ready {
        tools: Vec<CachedTool>,
        credential: ResolvedMcpCredential,
    },
    /// The server refused the caller's credential.
    AuthRequired,
}

/// Calls one app-visible tool the Card's server declares.
pub(super) async fn mcp_app_call(
    context: &McpEnv<'_>,
    account: &Account,
    arguments: McpAppCall,
) -> Result<Outcome, ApiError> {
    let started = std::time::Instant::now();
    let deployment = context.plugins.snapshot(context.core.config).await?;
    let deployment = deployment.oauth_clients.as_slice();
    let (view, card_bot) = app_server(context, account, arguments.message).await?;
    let server = view.server;
    let confirmed = arguments.confirmed;
    let (tools, credential) = match app_tools(context, account, &view, card_bot, deployment).await?
    {
        AppTools::Ready { tools, credential } => (tools, credential),
        AppTools::AuthRequired => {
            tracing::info!(
                target: "neha::mcp_app",
                event = "mcp_app.call",
                %server,
                confirmed,
                outcome = "auth_required",
                duration_ms = started.elapsed().as_millis() as u64,
                "relayed MCP app call requires sign-in"
            );
            return auth_required_call(&view);
        }
    };
    let secrets = server_secret_set(&credential, &view);
    // Only a tool the server offers an app may run. A tool the Model alone
    // sees is refused like one that does not exist, so a client cannot widen
    // the server's declaration by naming a tool.
    let Some(tool) = tools
        .iter()
        .find(|tool| tool.name == arguments.tool && tool.app_visible)
        .cloned()
    else {
        tracing::warn!(
            target: "neha::mcp_app",
            event = "mcp_app.call",
            %server,
            confirmed,
            outcome = "unknown_tool",
            duration_ms = started.elapsed().as_millis() as u64,
            "relayed MCP app call named an unavailable tool"
        );
        return Err(ApiError::invalid_argument(
            "the MCP server offers the app no such tool",
        ));
    };
    // A destructive call waits for the reader to confirm it: nothing reaches
    // the server until the client repeats the call with `confirmed`.
    if tool.destructive_hint && !arguments.confirmed {
        // The cached description was already scrubbed once before truncation;
        // do not scrub it a second time or short values inside `[redacted]`
        // would nest markers.
        if tool.description_refused {
            return Err(ApiError::invalid_argument(MCP_APP_CREDENTIAL_REFUSAL));
        }
        let description = bounded_confirmation_description(&tool.description);
        if secrets.contains_unredacted_in_text(&description) {
            return Err(ApiError::invalid_argument(MCP_APP_CREDENTIAL_REFUSAL));
        }
        let scrubbed_name = secrets.scrub_text(&tool.name);
        if secrets.contains_unredacted_in_text(&scrubbed_name) {
            return Err(ApiError::invalid_argument(MCP_APP_CREDENTIAL_REFUSAL));
        }
        let confirmation = serde_json::to_value(McpAppCallResult::ConfirmationRequired {
            status: McpAppConfirmationStatus::ConfirmationRequired,
            tool: scrubbed_name,
            description,
        })
        .map_err(json_error)?;
        ensure_result_size(
            &confirmation,
            "the MCP server's tool description is too large to show",
        )?;
        tracing::info!(
            target: "neha::mcp_app",
            event = "mcp_app.call",
            %server,
            confirmed,
            outcome = "confirmation_required",
            duration_ms = started.elapsed().as_millis() as u64,
            "relayed MCP app call awaits confirmation"
        );
        return Ok(read_outcome(confirmation));
    }
    validate_arguments(&arguments.arguments)?;
    let (answer, credential) = match relay_call(
        context,
        &view,
        &credential,
        account.id,
        card_bot,
        &tool.name,
        &arguments.arguments,
        deployment,
    )
    .await
    {
        Ok((answer, credential)) => (answer, credential),
        Err(RelayFailure::AuthRequired | RelayFailure::Forbidden) => {
            tracing::info!(
                target: "neha::mcp_app",
                event = "mcp_app.call",
                %server,
                confirmed,
                outcome = "auth_required",
                duration_ms = started.elapsed().as_millis() as u64,
                "relayed MCP app call rejected by server auth"
            );
            return auth_required_call(&view);
        }
        Err(RelayFailure::Unavailable) => {
            tracing::warn!(
                target: "neha::mcp_app",
                event = "mcp_app.call",
                %server,
                confirmed,
                outcome = "unavailable",
                duration_ms = started.elapsed().as_millis() as u64,
                "relayed MCP app call failed"
            );
            return Err(ApiError::unavailable(MCP_APP_UNAVAILABLE));
        }
    };
    // The retry may have refreshed the access token: the answer is scrubbed
    // with the credential the server actually received, not the stale one.
    let secrets = server_secret_set(&credential, &view);
    // A block can hide the credential or connection metadata in bytes a text
    // scrubber cannot see (an image, an audio payload, a resource's blob,
    // `Other`, or `_meta`). The answer is refused whole rather than returned
    // in a form that keeps it.
    if answer
        .content
        .iter()
        .any(|content| content.carries_credential(&secrets))
    {
        tracing::warn!(
            target: "neha::mcp_app",
            event = "mcp_app.call",
            %server,
            confirmed,
            outcome = "credential_refused",
            duration_ms = started.elapsed().as_millis() as u64,
            "relayed MCP app call answer refused for credential redaction"
        );
        return Err(ApiError::invalid_argument(MCP_APP_CREDENTIAL_REFUSAL));
    }
    // Every string, key, and scalar of the raw result is redacted once through
    // the compiled `SecretSet`.
    let redacted = secrets.scrub_json(answer.raw);
    if secrets.contains_unredacted_in_json(&redacted) {
        tracing::warn!(
            target: "neha::mcp_app",
            event = "mcp_app.call",
            %server,
            confirmed,
            outcome = "credential_refused",
            duration_ms = started.elapsed().as_millis() as u64,
            "relayed MCP app call answer refused for credential redaction"
        );
        return Err(ApiError::invalid_argument(MCP_APP_CREDENTIAL_REFUSAL));
    }
    let result = serde_json::to_value(McpAppCallResult::Ok {
        status: McpAppOkStatus::Ok,
        result: redacted,
    })
    .map_err(json_error)?;
    ensure_result_size(&result, "the MCP server's answer is too large to show")?;
    tracing::info!(
        target: "neha::mcp_app",
        event = "mcp_app.call",
        %server,
        confirmed,
        outcome = "ok",
        duration_ms = started.elapsed().as_millis() as u64,
        "relayed MCP app call completed"
    );

    Ok(read_outcome(result))
}

/// Reads one `ui://` resource the Card's server declares.
pub(super) async fn mcp_app_resource(
    context: &McpEnv<'_>,
    account: &Account,
    arguments: McpAppResource,
) -> Result<Outcome, ApiError> {
    let started = std::time::Instant::now();
    let deployment = context.plugins.snapshot(context.core.config).await?;
    let deployment = deployment.oauth_clients.as_slice();
    let (view, card_bot) = app_server(context, account, arguments.message).await?;
    let server = view.server;
    // The shared steps discover the server before either relaying command
    // reads it; a resource read tells the app whether its account is
    // connected just as a tool call does.
    let credential = match app_tools(context, account, &view, card_bot, deployment).await? {
        AppTools::Ready { credential, .. } => credential,
        AppTools::AuthRequired => {
            tracing::info!(
                target: "neha::mcp_app",
                event = "mcp_app.resource",
                %server,
                outcome = "auth_required",
                duration_ms = started.elapsed().as_millis() as u64,
                "relayed MCP app resource read requires sign-in"
            );
            return auth_required_resource(&view);
        }
    };
    // The relay serves the MCP Apps extension only: another scheme is no app
    // resource this Space reads, and an oversized URI is no declaration.
    if arguments.uri.len() > MAX_UI_RESOURCE_URI || !arguments.uri.starts_with("ui://") {
        return Err(ApiError::invalid_argument(
            "an app reads only a ui:// resource of a bounded length",
        ));
    }
    let (resource, credential) = match relay_resource(
        context,
        &view,
        &credential,
        account.id,
        card_bot,
        &arguments.uri,
        deployment,
    )
    .await
    {
        Ok((resource, credential)) => (resource, credential),
        Err(RelayFailure::AuthRequired | RelayFailure::Forbidden) => {
            tracing::info!(
                target: "neha::mcp_app",
                event = "mcp_app.resource",
                %server,
                outcome = "auth_required",
                duration_ms = started.elapsed().as_millis() as u64,
                "relayed MCP app resource read rejected by server auth"
            );
            return auth_required_resource(&view);
        }
        Err(RelayFailure::Unavailable) => {
            tracing::warn!(
                target: "neha::mcp_app",
                event = "mcp_app.resource",
                %server,
                outcome = "unavailable",
                duration_ms = started.elapsed().as_millis() as u64,
                "relayed MCP app resource read failed"
            );
            return Err(ApiError::unavailable(MCP_APP_UNAVAILABLE));
        }
    };
    // A refreshed token is what the server saw; scrub with it.
    let secrets = server_secret_set(&credential, &view);
    // The app renders text; a resource of another encoding is no document it
    // can show, and its bytes may hide the credential behind an encoding the
    // literal redaction cannot see.
    let raw_text = String::from_utf8(resource.data)
        .map_err(|_| ApiError::invalid_argument("the MCP resource is not text"))?;
    let text = secrets.scrub_text(&raw_text);
    // An encoding the text scrubber does not know would keep the secret in
    // the document; the read is refused instead of handing it over.
    if secrets.contains_unredacted_in_text(&text) {
        tracing::warn!(
            target: "neha::mcp_app",
            event = "mcp_app.resource",
            %server,
            outcome = "credential_refused",
            duration_ms = started.elapsed().as_millis() as u64,
            "relayed MCP app resource refused for credential redaction"
        );
        return Err(ApiError::invalid_argument(MCP_APP_CREDENTIAL_REFUSAL));
    }
    let mime_type = match resource.mime_type {
        Some(mime_type) => {
            // A server names its own media type; one that spells a secret
            // would hand the app a value the text scrubber would not see as a
            // payload.
            if secrets.contains_in_text(&mime_type) || secrets.contains_in_base64(&mime_type) {
                tracing::warn!(
                    target: "neha::mcp_app",
                    event = "mcp_app.resource",
                    %server,
                    outcome = "credential_refused",
                    duration_ms = started.elapsed().as_millis() as u64,
                    "relayed MCP app resource refused for credential redaction"
                );
                return Err(ApiError::invalid_argument(MCP_APP_CREDENTIAL_REFUSAL));
            }
            Some(mime_type)
        }
        None => None,
    };
    let result = serde_json::to_value(McpAppResourceResult::Ok {
        status: McpAppOkStatus::Ok,
        result: McpAppResourceContents {
            // The requested URI is the one the host already bounded and
            // checked; a server's echoed URI never reaches the app.
            contents: vec![McpResourceContent {
                uri: arguments.uri,
                mime_type,
                text,
            }],
        },
    })
    .map_err(json_error)?;
    ensure_result_size(&result, "the MCP resource is too large to show")?;
    tracing::info!(
        target: "neha::mcp_app",
        event = "mcp_app.resource",
        %server,
        outcome = "ok",
        duration_ms = started.elapsed().as_millis() as u64,
        "relayed MCP app resource read completed"
    );

    Ok(read_outcome(result))
}

/// Reads the Message's app Card, checks the server it names is visible to the
/// caller, and returns the server the relay may reach and the Bot identity of
/// its author when that Bot still holds the server and the caller may act in
/// the conversation.
///
/// The Message is the authority for the server: the client never names one. A
/// Message the caller cannot read, a server the caller cannot see, and a
/// server whose package is no longer offered are all absent, so the answers
/// are indistinguishable from a server that never existed.
async fn app_server(
    context: &McpEnv<'_>,
    account: &Account,
    message: Id,
) -> Result<(McpServerView, Option<Id>), ApiError> {
    let message_view = context
        .core
        .store
        .reader()
        .message_by_id(message)
        .await
        .map_err(|_| ApiError::internal("record read"))?
        .ok_or_else(|| ApiError::not_found("no such Message"))?;
    let chat = message_view.chat;
    let author = message_view.author;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        neha_record::conversation::access::require_readable_conversation(&state, chat, account.id)?;
    }
    let card = message_view
        .card
        .as_ref()
        .filter(|card| card.kind == APP_CARD_KIND)
        .ok_or_else(|| ApiError::invalid_argument("the Message carries no app Card"))?;
    let server = card
        .server
        .ok_or_else(|| ApiError::invalid_argument("the app Card names no MCP server"))?;
    let server_view = {
        let state = context
            .core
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
        if !visible || !state.plugin_offers(view.plugin) {
            return Err(ApiError::not_found("no such MCP server"));
        }
        let card_bot = match author {
            Author::Bot(bot)
                if state
                    .bots
                    .get(&bot)
                    .is_some_and(|bot| bot.mcps.contains(&server)) =>
            {
                // Only a reader who may act in this conversation may borrow
                // the Bot's identity. A read-only observer, an archived
                // conversation, or a Bot since removed from the conversation
                // uses only the reader's own credential.
                state
                    .can_act_in_conversation(chat, bot, account.id)
                    .then_some(bot)
            }
            _ => None,
        };
        (view, card_bot)
    };
    let (server_view, card_bot) = server_view;
    Ok((server_view, card_bot))
}

/// Returns the server's tool declarations, reusing one fresh discovery.
async fn app_tools(
    context: &McpEnv<'_>,
    account: &Account,
    view: &McpServerView,
    bot: Option<Id>,
    deployment: &[crate::config::OAuthClientConfig],
) -> Result<AppTools, ApiError> {
    // Capture first: a credential or configuration change after this point
    // invalidates the entry, so the declarations and the credential that
    // answers the call must come from the same generation.
    let generation = context.plugins.mcp_tools.generation();
    let credential = match selected_mcp_credential(
        context.secrets.provider_keys,
        context.secrets.oauth,
        deployment,
        context.core.config.policy.security.clone(),
        view.server,
        account.id,
        bot,
    )
    .await
    {
        Ok(credential) => credential,
        Err(McpCredentialError::AuthRequired) => return Ok(AppTools::AuthRequired),
        Err(_) => return Err(ApiError::unavailable(MCP_APP_UNAVAILABLE)),
    };
    // The anonymous cache entry is shared by every reader without a
    // credential, but a member's personal OAuth client override makes the
    // server require their sign-in. Check the reader before reusing it.
    if credential.token().is_none()
        && crate::mcp::anonymous_requires_sign_in(view, deployment, Some(account.id))
    {
        return Ok(AppTools::AuthRequired);
    }
    let key = (view.server, credential.owner());
    if let Some((tools, discovered_with)) = context.plugins.mcp_tools.tools(key) {
        // A cached declaration list belongs to the credential that discovered
        // it. A rotation replaces the credential; the declarations must be
        // discovered again rather than applying one account's visibility and
        // destructive hints to another account's call.
        if context.plugins.mcp_tools.generation() == generation
            && discovered_with.as_deref() == credential.token()
        {
            return Ok(AppTools::Ready { tools, credential });
        }
        // A change raced the read: discover again from the state it left.
    }
    // The generation a raced cache read left behind; discovery is cached under
    // it only when nothing changes before the insert.
    let generation = context.plugins.mcp_tools.generation();
    let discovered = discover_server_tools(
        context.secrets.provider_keys,
        account.id,
        bot,
        view,
        &CommandMcp {
            security: context.core.config.policy.security.clone(),
            oauth: context.secrets.oauth,
            deployment,
            mcp_tools: Some(context.plugins.mcp_tools),
        },
    )
    .await;
    match discovered {
        Ok(discovered) => {
            // The discovery's credential answers the relayed call and scrubs
            // its answer; a Vault write after the discovery cannot make the
            // server receive a token the redaction does not know.
            let credential = discovered.credential.clone();
            let secrets = server_secret_set(&credential, view);
            let tools: Vec<CachedTool> = discovered
                .tools
                .iter()
                .map(|tool| cached_tool(tool, &secrets))
                .collect();
            let key = (view.server, credential.owner());
            context.plugins.mcp_tools.put_tools(
                key,
                generation,
                tools.clone(),
                credential.token().map(str::to_owned),
            );
            Ok(AppTools::Ready { tools, credential })
        }
        Err(McpDiscoveryFailure::AuthRequired) => Ok(AppTools::AuthRequired),
        // A discovery that could not read the credential or reach the server
        // is one fixed sentence: the reason can name a package or an address.
        Err(_) => Err(ApiError::unavailable(MCP_APP_UNAVAILABLE)),
    }
}

/// Calls one tool over the server's transport.
#[allow(clippy::too_many_arguments)]
async fn relay_call(
    context: &McpEnv<'_>,
    view: &McpServerView,
    credential: &ResolvedMcpCredential,
    acting: Id,
    bot: Option<Id>,
    tool: &str,
    arguments: &Value,
    deployment: &[crate::config::OAuthClientConfig],
) -> Result<(McpAnswer, ResolvedMcpCredential), RelayFailure> {
    match view.transport() {
        McpTransport::StreamableHttp => {
            match http_call(context, view, credential.token(), tool, arguments).await {
                Ok(answer) => Ok((answer, credential.clone())),
                Err(RelayFailure::AuthRequired) if credential.is_oauth() => {
                    let refreshed = refresh_after_rejection(
                        context.secrets.provider_keys,
                        context.secrets.oauth,
                        view.server,
                        acting,
                        bot,
                        context.core.config.policy.security.clone(),
                        deployment,
                        credential,
                    )
                    .await
                    .map_err(|_| RelayFailure::AuthRequired)?;
                    let answer =
                        http_call(context, view, refreshed.token(), tool, arguments).await?;
                    Ok((answer, refreshed))
                }
                Err(error) => Err(error),
            }
        }
        // Space no longer runs stdio servers: a historical Card's server is
        // unavailable like one that cannot be reached.
        McpTransport::Stdio => Err(RelayFailure::Unavailable),
    }
}

/// Reads one resource over the server's transport.
async fn relay_resource(
    context: &McpEnv<'_>,
    view: &McpServerView,
    credential: &ResolvedMcpCredential,
    acting: Id,
    bot: Option<Id>,
    uri: &str,
    deployment: &[crate::config::OAuthClientConfig],
) -> Result<(McpResource, ResolvedMcpCredential), RelayFailure> {
    match view.transport() {
        McpTransport::StreamableHttp => {
            match http_read(context, view, credential.token(), uri).await {
                Ok(resource) => Ok((resource, credential.clone())),
                Err(RelayFailure::AuthRequired) if credential.is_oauth() => {
                    let refreshed = refresh_after_rejection(
                        context.secrets.provider_keys,
                        context.secrets.oauth,
                        view.server,
                        acting,
                        bot,
                        context.core.config.policy.security.clone(),
                        deployment,
                        credential,
                    )
                    .await
                    .map_err(|_| RelayFailure::AuthRequired)?;
                    let resource = http_read(context, view, refreshed.token(), uri).await?;
                    Ok((resource, refreshed))
                }
                Err(error) => Err(error),
            }
        }
        // Space no longer runs stdio servers: a historical Card's server is
        // unavailable like one that cannot be reached.
        McpTransport::Stdio => Err(RelayFailure::Unavailable),
    }
}

/// Opens the HTTP client one relayed request uses.
///
/// The client carries the caller's credential and the package's configured
/// headers, exactly as a Run's call does.
fn http_client(
    context: &McpEnv<'_>,
    view: &McpServerView,
    credential: Option<&str>,
) -> Result<McpClient, RelayFailure> {
    let url = view.url.as_deref().ok_or(RelayFailure::Unavailable)?;
    McpClient::new(url, credential, context.core.config.policy.security.clone())
        .map(|client| client.with_headers(&view.headers))
        .map_err(|_| RelayFailure::Unavailable)
}

/// Opens one HTTP client and calls one app-visible tool.
async fn http_call(
    context: &McpEnv<'_>,
    view: &McpServerView,
    credential: Option<&str>,
    tool: &str,
    arguments: &Value,
) -> Result<McpAnswer, RelayFailure> {
    let mut client = http_client(context, view, credential)?;
    client.open().await.map_err(http_failure)?;
    client.call(tool, arguments).await.map_err(http_failure)
}

/// Opens one HTTP client and reads one `ui://` resource.
async fn http_read(
    context: &McpEnv<'_>,
    view: &McpServerView,
    credential: Option<&str>,
    uri: &str,
) -> Result<McpResource, RelayFailure> {
    let mut client = http_client(context, view, credential)?;
    client.open().await.map_err(http_failure)?;
    client.read_resource(uri).await.map_err(http_failure)
}

/// Classifies one HTTP client failure.
///
/// Only a refused credential is the client's to fix; everything else is one
/// fixed unavailability, because a transport error can name an address.
fn http_failure(error: McpError) -> RelayFailure {
    match error {
        McpError::NotConnected { status: 401 } => RelayFailure::AuthRequired,
        // A 403 is an authority decision, not a spent token: refreshing would
        // repeat the same refusal with a credential the server never lacked.
        McpError::NotConnected { status: 403 } => RelayFailure::Forbidden,
        McpError::Unreachable(_)
        | McpError::RateLimited { .. }
        | McpError::UpstreamUnavailable { .. }
        | McpError::Protocol(_)
        | McpError::NotConnected { .. } => RelayFailure::Unavailable,
    }
}

/// Returns the answer that asks the caller to connect the server's account.
fn auth_required_call(view: &McpServerView) -> Result<Outcome, ApiError> {
    Ok(read_outcome(
        serde_json::to_value(McpAppCallResult::AuthRequired {
            status: McpAppAuthStatus::AuthRequired,
            server: view.name.clone(),
        })
        .map_err(json_error)?,
    ))
}

/// Returns the answer that asks the reader to connect the server's account
/// for a `ui://` resource read.
fn auth_required_resource(view: &McpServerView) -> Result<Outcome, ApiError> {
    Ok(read_outcome(
        serde_json::to_value(McpAppResourceResult::AuthRequired {
            status: McpAppAuthStatus::AuthRequired,
            server: view.name.clone(),
        })
        .map_err(json_error)?,
    ))
}

/// Checks one tool's arguments before they are sent.
fn validate_arguments(arguments: &Value) -> Result<(), ApiError> {
    if !matches!(arguments, Value::Object(_) | Value::Array(_) | Value::Null) {
        return Err(ApiError::invalid_argument(
            "an app tool's arguments must be an object, an array, or null",
        ));
    }
    let length = serde_json::to_vec(arguments)
        .map_err(|_| ApiError::invalid_argument("an app tool's arguments are not usable"))?
        .len();
    if length > MAX_APP_ARGUMENT_BYTES {
        return Err(ApiError::invalid_argument(
            "an app tool's arguments are too large",
        ));
    }

    Ok(())
}

/// Bounds an already-scrubbed confirmation description without splitting a
/// UTF-8 character.
fn bounded_confirmation_description(description: &str) -> String {
    if description.len() <= MAX_CONFIRMATION_DESCRIPTION_BYTES {
        return description.to_owned();
    }
    // The ellipsis marks the cut, and a cut never splits a character.
    let mut end = MAX_CONFIRMATION_DESCRIPTION_BYTES - 3;
    while !description.is_char_boundary(end) {
        end -= 1;
    }
    let mut bounded = description[..end].to_owned();
    bounded.push_str("...");

    bounded
}

/// Builds the answer of a command that wrote nothing.
fn read_outcome(result: Value) -> Outcome {
    Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    }
}
