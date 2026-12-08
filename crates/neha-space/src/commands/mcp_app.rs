//! The command surface's relay between one app Card and its MCP server.
//!
//! The Card the Message recorded names the server; the client never names one
//! itself. Every call uses the acting reader's credential, never the Account
//! that sent the Message. The relay writes no record: a tool call's effect is
//! the server's, and a resource read is a read.
//!
//! Nothing here logs, echoes, or records a URL, a configured header, or a
//! credential. A transport failure becomes one fixed sentence, a destructive
//! call waits for the reader to confirm it, and a server's answer is redacted
//! with the credential the call used before it reaches the client.

use neha::id::Id;
use neha::record::{APP_CARD_KIND, McpScope, McpTransport};
use neha::surface::{McpAppCall, McpAppResource};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use crate::mcp::{MAX_UI_RESOURCE_URI, McpAnswer, McpClient, McpError, McpResource};
use crate::runs::{McpDiscoveryFailure, discover_server_tools};
use crate::state::McpServerView;

use super::mcp::{
    STDIO_CALL_TIMEOUT, StdioDeadline, selected_mcp_credential, stdio_spec_with_credential,
};
use super::mcp_tools::{CachedTool, cached_tool};
use super::runs::{
    CommandMcp, Scrubbed, carries_credential, scrubbed_credential_text, serialized_redacted,
};
use super::{CommandContext, Outcome, ensure_result_size};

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
    /// The server refused the credential; the client can connect an account.
    AuthRequired,
    /// The server is unreachable, refused the launch, or broke the protocol.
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
        credential: Option<String>,
    },
    /// The server refused the caller's credential.
    AuthRequired,
}

/// The secret one relayed request keeps out of its answer.
///
/// The credential is carried both as the plain secret and as one of the
/// scrubber's values, so its base64 and percent-encoded spellings are removed
/// too. A server that echoes its credential in an encoded form cannot hand it
/// to the app.
struct AppScrub {
    secret: String,
    values: Vec<String>,
}

impl AppScrub {
    /// Collects the credential, the server's address, and its configured
    /// headers: the tool-list path already hides declarations that name any of
    /// them, so a relayed answer must not hand them to the app either.
    fn new(credential: Option<&str>, view: &McpServerView) -> Self {
        let secret = credential.unwrap_or_default().to_owned();
        let mut values = Vec::new();
        if !secret.is_empty() {
            values.push(secret.clone());
        }
        // Every configured value is scrubbed, however short: a header the
        // package configures is not the App's to receive, and a one-word
        // answer is cheaper to lose than a configured value.
        let mut connection: Vec<&String> = view.headers.values().collect();
        if let Some(url) = &view.url {
            connection.push(url);
        }
        values.extend(connection.into_iter().cloned());
        values.retain(|value| !value.is_empty());
        values.sort_unstable();
        values.dedup();
        Self { secret, values }
    }

    fn secret(&self) -> &str {
        &self.secret
    }

    fn scrubbed(&self) -> Scrubbed<'_> {
        Scrubbed {
            token: None,
            values: &self.values,
        }
    }
}

/// Calls one app-visible tool the Card's server declares.
pub(super) async fn mcp_app_call(
    context: &CommandContext<'_>,
    account: &Account,
    arguments: McpAppCall,
) -> Result<Outcome, ApiError> {
    let view = app_server(context, account, arguments.message).await?;
    let (tools, credential) = match app_tools(context, account, &view).await? {
        AppTools::Ready { tools, credential } => (tools, credential),
        AppTools::AuthRequired => return Ok(auth_required(&view)),
    };
    let scrub = AppScrub::new(credential.as_deref(), &view);
    let secret = scrub.secret();
    // Only a tool the server offers an app may run. A tool the Model alone
    // sees is refused like one that does not exist, so a client cannot widen
    // the server's declaration by naming a tool.
    let Some(tool) = tools
        .iter()
        .find(|tool| tool.name == arguments.tool && tool.app_visible)
        .cloned()
    else {
        return Err(ApiError::invalid_argument(
            "the MCP server offers the app no such tool",
        ));
    };
    // A destructive call waits for the reader to confirm it: nothing reaches
    // the server until the client repeats the call with `confirmed`.
    if tool.destructive_hint && !arguments.confirmed {
        let description = confirmation_description(&tool.description, &scrub);
        // A description the text scrubber cannot fully clean must not be
        // shown: the whole call is refused instead.
        if carries_credential(&Value::String(description.clone()), secret) {
            return Err(ApiError::invalid_argument(MCP_APP_CREDENTIAL_REFUSAL));
        }
        let confirmation = json!({
            "status": "confirmation_required",
            "tool": scrubbed_credential_text(&tool.name, secret, scrub.scrubbed()),
            "description": description,
        });
        ensure_result_size(
            &confirmation,
            "the MCP server's tool description is too large to show",
        )?;
        return Ok(read_outcome(confirmation));
    }
    validate_arguments(&arguments.arguments)?;
    let answer = match relay_call(
        context,
        &view,
        credential.as_deref(),
        &tool.name,
        &arguments.arguments,
    )
    .await
    {
        Ok(answer) => answer,
        Err(RelayFailure::AuthRequired) => return Ok(auth_required(&view)),
        Err(RelayFailure::Unavailable) => {
            return Err(ApiError::unavailable(MCP_APP_UNAVAILABLE));
        }
    };
    // A block can hide the credential in bytes a text scrubber cannot see (an
    // image, an audio payload, a resource's blob). The answer is refused whole
    // rather than returned in a form that keeps it.
    if answer
        .content
        .iter()
        .any(|content| content.carries_credential(secret))
    {
        return Err(ApiError::invalid_argument(MCP_APP_CREDENTIAL_REFUSAL));
    }
    // Every string of the raw result is redacted before it is serialized: the
    // server's own answer enters the client exactly as the server sent it,
    // minus the credential the call used, in any spelling a tool can echo.
    let redacted = serialized_redacted(&answer.raw, secret, scrub.scrubbed());
    let redacted: Value =
        serde_json::from_str(&redacted).map_err(|_| ApiError::internal("bad command result"))?;
    // The scrubber removes the forms it knows; an encoding it does not know
    // leaves the credential behind, and the whole answer is refused instead.
    if carries_credential(&redacted, secret) {
        return Err(ApiError::invalid_argument(MCP_APP_CREDENTIAL_REFUSAL));
    }
    let result = json!({"status": "ok", "result": redacted});
    ensure_result_size(&result, "the MCP server's answer is too large to show")?;

    Ok(read_outcome(result))
}

/// Reads one `ui://` resource the Card's server declares.
pub(super) async fn mcp_app_resource(
    context: &CommandContext<'_>,
    account: &Account,
    arguments: McpAppResource,
) -> Result<Outcome, ApiError> {
    let view = app_server(context, account, arguments.message).await?;
    // The shared steps discover the server before either relaying command
    // reads it; a resource read tells the app whether its account is
    // connected just as a tool call does.
    let credential = match app_tools(context, account, &view).await? {
        AppTools::Ready { credential, .. } => credential,
        AppTools::AuthRequired => return Ok(auth_required(&view)),
    };
    let scrub = AppScrub::new(credential.as_deref(), &view);
    // The relay serves the MCP Apps extension only: another scheme is no app
    // resource this Space reads, and an oversized URI is no declaration.
    if arguments.uri.len() > MAX_UI_RESOURCE_URI || !arguments.uri.starts_with("ui://") {
        return Err(ApiError::invalid_argument(
            "an app reads only a ui:// resource of a bounded length",
        ));
    }
    let resource = match relay_resource(context, &view, credential.as_deref(), &arguments.uri).await
    {
        Ok(resource) => resource,
        Err(RelayFailure::AuthRequired) => return Ok(auth_required(&view)),
        Err(RelayFailure::Unavailable) => {
            return Err(ApiError::unavailable(MCP_APP_UNAVAILABLE));
        }
    };
    // The app renders text; a resource of another encoding is no document it
    // can show, and its bytes may hide the credential behind an encoding the
    // literal redaction cannot see.
    let text = String::from_utf8(resource.data)
        .map_err(|_| ApiError::invalid_argument("the MCP resource is not text"))?;
    let text = scrubbed_credential_text(&text, scrub.secret(), scrub.scrubbed());
    // An encoding the text scrubber does not know would keep the credential
    // in the document; the read is refused instead of handing it over.
    if carries_credential(&Value::String(text.clone()), scrub.secret()) {
        return Err(ApiError::invalid_argument(MCP_APP_CREDENTIAL_REFUSAL));
    }
    let mut content = serde_json::Map::new();
    // The requested URI is the one the host already bounded and checked; a
    // server's echoed URI never reaches the app.
    content.insert("uri".to_owned(), json!(arguments.uri));
    if let Some(mime_type) = resource.mime_type {
        // A server names its own media type; one that spells a secret would
        // hand the app a value the text scrubber would not see as a payload.
        let scrubbed = scrubbed_credential_text(&mime_type, scrub.secret(), scrub.scrubbed());
        if scrubbed != mime_type
            || carries_credential(&Value::String(mime_type.clone()), scrub.secret())
        {
            return Err(ApiError::invalid_argument(MCP_APP_CREDENTIAL_REFUSAL));
        }
        content.insert("mimeType".to_owned(), json!(mime_type));
    }
    content.insert("text".to_owned(), json!(text));
    let result = json!({
        "status": "ok",
        "result": {"contents": [Value::Object(content)]},
    });
    ensure_result_size(&result, "the MCP resource is too large to show")?;

    Ok(read_outcome(result))
}

/// Reads the Message's app Card, checks the server it names is visible to the
/// caller, and returns the server the relay may reach.
///
/// The Message is the authority for the server: the client never names one. A
/// Message the caller cannot read, a server the caller cannot see, and a
/// server whose package is no longer offered are all absent, so the answers
/// are indistinguishable from a server that never existed.
async fn app_server(
    context: &CommandContext<'_>,
    account: &Account,
    message: Id,
) -> Result<McpServerView, ApiError> {
    let view = context
        .store
        .reader()
        .message_by_id(message)
        .await
        .map_err(|_| ApiError::internal("record read"))?
        .ok_or_else(|| ApiError::not_found("no such Message"))?;
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        crate::conversation::access::require_readable_conversation(&state, view.chat, account.id)?;
    }
    let card = view
        .card
        .as_ref()
        .filter(|card| card.kind == APP_CARD_KIND)
        .ok_or_else(|| ApiError::invalid_argument("the Message carries no app Card"))?;
    let server = card
        .server
        .ok_or_else(|| ApiError::invalid_argument("the app Card names no MCP server"))?;
    let server_view = {
        let state = context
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
        view
    };
    Ok(server_view)
}

/// Returns the server's tool declarations, reusing one fresh discovery.
async fn app_tools(
    context: &CommandContext<'_>,
    account: &Account,
    view: &McpServerView,
) -> Result<AppTools, ApiError> {
    let key = (view.server, account.id);
    // Capture first: a credential or configuration change after this point
    // invalidates the entry, so the declarations and the credential that
    // answers the call must come from the same generation.
    let generation = context.mcp_tools.generation();
    if let Some((tools, discovered_with)) = context.mcp_tools.tools(key) {
        // The credential is the caller's own, or the Space's when the caller
        // has none. The Message's author and acting User are never consulted:
        // another account's credential must not answer this caller's request.
        let credential = selected_mcp_credential(context.secrets, view.server, account.id)
            .await
            .map_err(ApiError::invalid_argument)?;
        // A cached declaration list belongs to the credential that discovered
        // it. A rotation replaces the credential; the declarations must be
        // discovered again rather than applying one account's visibility and
        // destructive hints to another account's call.
        if context.mcp_tools.generation() == generation
            && discovered_with.as_deref() == credential.as_deref()
        {
            return Ok(AppTools::Ready { tools, credential });
        }
        // A change raced the read: discover again from the state it left.
    }
    // The generation a raced cache read left behind; discovery is cached under
    // it only when nothing changes before the insert.
    let generation = context.mcp_tools.generation();
    let discovered = discover_server_tools(
        context.state,
        context.local_plugins,
        context.secrets,
        Id::new(),
        account.id,
        view,
        &CommandMcp {
            blobs: context.blobs,
            security: context.config.policy.security,
        },
    )
    .await;
    match discovered {
        Ok(discovered) => {
            // The discovery's credential answers the relayed call and scrubs
            // its answer; a Vault write after the discovery cannot make the
            // server receive a token the redaction does not know.
            let credential = discovered.credential.clone();
            let tools: Vec<CachedTool> = discovered
                .tools
                .iter()
                .map(|tool| cached_tool(tool, credential.as_deref(), view))
                .collect();
            context
                .mcp_tools
                .put_tools(key, generation, tools.clone(), credential.clone());
            Ok(AppTools::Ready { tools, credential })
        }
        Err(McpDiscoveryFailure::AuthRequired) => Ok(AppTools::AuthRequired),
        // A discovery that could not read the credential, reach the server,
        // or launch the process is one fixed sentence: the reason can name a
        // path, a package, or an address.
        Err(_) => Err(ApiError::unavailable(MCP_APP_UNAVAILABLE)),
    }
}

/// Calls one tool over the server's transport.
async fn relay_call(
    context: &CommandContext<'_>,
    view: &McpServerView,
    credential: Option<&str>,
    tool: &str,
    arguments: &Value,
) -> Result<McpAnswer, RelayFailure> {
    match view.transport() {
        McpTransport::StreamableHttp => {
            let mut client = http_client(context, view, credential)?;
            client.open().await.map_err(http_failure)?;
            client.call(tool, arguments).await.map_err(http_failure)
        }
        McpTransport::Stdio => {
            // One budget covers the launch, the handshake, and the call: a
            // server cannot spend one action's time more than once.
            let deadline = StdioDeadline::after(STDIO_CALL_TIMEOUT);
            let called = deadline
                .run(async {
                    let mut client = stdio_client(context, view, credential).await?;
                    client.open().await.map_err(|_| RelayFailure::Unavailable)?;
                    client
                        .call(tool, arguments.clone())
                        .await
                        .map_err(|_| RelayFailure::Unavailable)
                })
                .await;
            match called {
                Ok(result) => result,
                Err(_) => Err(RelayFailure::Unavailable),
            }
        }
    }
}

/// Reads one resource over the server's transport.
async fn relay_resource(
    context: &CommandContext<'_>,
    view: &McpServerView,
    credential: Option<&str>,
    uri: &str,
) -> Result<McpResource, RelayFailure> {
    match view.transport() {
        McpTransport::StreamableHttp => {
            let mut client = http_client(context, view, credential)?;
            client.open().await.map_err(http_failure)?;
            client.read_resource(uri).await.map_err(http_failure)
        }
        McpTransport::Stdio => {
            // The same one budget a call gets: a read launched past the
            // deadline never starts a process.
            let deadline = StdioDeadline::after(STDIO_CALL_TIMEOUT);
            let read = deadline
                .run(async {
                    let mut client = stdio_client(context, view, credential).await?;
                    client.open().await.map_err(|_| RelayFailure::Unavailable)?;
                    client
                        .read_resource(uri)
                        .await
                        .map_err(|_| RelayFailure::Unavailable)
                })
                .await;
            match read {
                Ok(result) => result,
                Err(_) => Err(RelayFailure::Unavailable),
            }
        }
    }
}

/// Opens the HTTP client one relayed request uses.
///
/// The client carries the caller's credential and the package's configured
/// headers, exactly as a Run's call does.
fn http_client(
    context: &CommandContext<'_>,
    view: &McpServerView,
    credential: Option<&str>,
) -> Result<McpClient, RelayFailure> {
    let url = view.url.as_deref().ok_or(RelayFailure::Unavailable)?;
    McpClient::new(url, credential, context.config.policy.security)
        .map(|client| client.with_headers(&view.headers))
        .map_err(|_| RelayFailure::Unavailable)
}

/// Starts the stdio client one relayed request uses.
async fn stdio_client(
    context: &CommandContext<'_>,
    view: &McpServerView,
    credential: Option<&str>,
) -> Result<crate::stdio::StdioClient, RelayFailure> {
    let spec = stdio_spec_with_credential(
        context.state,
        context.local_plugins,
        context.blobs,
        context.config.policy.security.allow_stdio_mcp,
        credential.map(str::to_owned),
        view,
    )
    .await
    .map_err(|_| RelayFailure::Unavailable)?;
    crate::stdio::StdioClient::start(spec)
        .await
        .map_err(|_| RelayFailure::Unavailable)
}

/// Classifies one HTTP client failure.
///
/// Only a refused credential is the client's to fix; everything else is one
/// fixed unavailability, because a transport error can name an address.
fn http_failure(error: McpError) -> RelayFailure {
    match error {
        McpError::NotConnected { status } if status == 401 || status == 403 => {
            RelayFailure::AuthRequired
        }
        McpError::Unreachable(_) | McpError::Protocol(_) | McpError::NotConnected { .. } => {
            RelayFailure::Unavailable
        }
    }
}

/// Returns the answer that asks the caller to connect the server's account.
fn auth_required(view: &McpServerView) -> Outcome {
    read_outcome(json!({
        "status": "auth_required",
        "server": view.name,
    }))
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

/// Bounds one confirmation description and keeps the credential out of it.
fn confirmation_description(description: &str, scrub: &AppScrub) -> String {
    let scrubbed = scrubbed_credential_text(description, scrub.secret(), scrub.scrubbed());
    if scrubbed.len() <= MAX_CONFIRMATION_DESCRIPTION_BYTES {
        return scrubbed;
    }
    // The ellipsis marks the cut, and a cut never splits a character.
    let mut end = MAX_CONFIRMATION_DESCRIPTION_BYTES - 3;
    while !scrubbed.is_char_boundary(end) {
        end -= 1;
    }
    let mut bounded = scrubbed[..end].to_owned();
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
