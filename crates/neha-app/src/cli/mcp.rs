//! The `neha mcp` command family.

use std::io::IsTerminal as _;
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::plugin::{McpUrlPreviewRequest, McpUrlPreviewView};
use neha::record::{McpScope, McpTransport, OAuthTokenAuthMethod};
use neha::surface::{CommandCall, McpAdd, McpDisconnect, VaultSecret};
use neha_space::oauth::CLIENT_METADATA_ORIGIN_REQUIRED;
use neha_space_api::responses::{
    McpAddResult, McpConnectResult, McpConnectionReason, McpDisconnectResult, McpOAuthClientResult,
    McpOAuthClientSource, McpOAuthInfoReason, McpOAuthInfoResult, McpRemoveResult, McpServer,
    McpToolsResult,
};

use super::escape_text;
use super::operator::OAuthClientAuthMethod;
use super::resolve::{confirm_destructive, read_secret, resolve_mcp};
use crate::client::{self, Credential};

use sign_in::{SIGN_IN_TIMEOUT, SignInReceiver, mcp_sign_in_start};

mod sign_in;

#[derive(Subcommand)]
pub(super) enum McpCommand {
    /// Connect an MCP server.
    ///
    /// `--scope` chooses whether a new server belongs to the Space (the
    /// default, which only the Admin may add) or to you alone. The credential
    /// is always stored in your own personal slot, never in a shared Space
    /// slot: naming an existing Space server again attaches your personal
    /// credential to it.
    ///
    /// The credential comes from NEHA_MCP_TOKEN, never from the command line.
    /// With the token set, the Space connects the server at once; naming an
    /// existing Space server again attaches the credential to it.
    ///
    /// Without the token, the HTTP server is tried anonymously. If it requires
    /// a credential, the command opens the browser to sign in. The sign-in is
    /// bound to a loopback receiver this command runs, so the browser brings
    /// the answer back to the terminal. Naming an existing server of the same
    /// name and address attaches your own credential to it; a new server enters
    /// the Space when the sign-in finishes.
    Add {
        /// The server's name, unique in the Space: letters, digits, or hyphens.
        name: String,
        /// The address it speaks Streamable HTTP at: https, or http on the
        /// Space's own loopback.
        url: String,
        /// For a new server, connect it for the signed-in User alone; without
        /// it a new server belongs to the Space, which only the Admin may add
        /// to. The credential is always your own personal credential.
        #[arg(long, value_parser = parse_mcp_scope)]
        scope: Option<McpScope>,
    },
    /// Probe a remote Streamable HTTP MCP server URL without adding it.
    Preview {
        /// The address it speaks Streamable HTTP at: https, or http on the
        /// Space's own loopback.
        url: String,
        /// Optional server name override: letters, digits, or hyphens.
        #[arg(long)]
        name: Option<String>,
        /// Print the preview as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List the MCP servers you may see.
    List {
        /// Print the MCP server list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List the tools one visible MCP server offers with your credential.
    Tools {
        /// The server identifier or exact name.
        server: String,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Attach your personal credential to an existing MCP server.
    ///
    /// Reads the token from `--token-stdin`, `--token-file`, `NEHA_MCP_TOKEN`,
    /// or a hidden terminal prompt; it is never an argument.
    Connect {
        /// The server identifier or exact name.
        server: String,
        /// Read the personal token from stdin.
        #[arg(long, conflicts_with = "token_file")]
        token_stdin: bool,
        /// Read the personal token from a file.
        #[arg(long, value_name = "PATH", conflicts_with = "token_stdin")]
        token_file: Option<PathBuf>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Disconnect an MCP server.
    Remove {
        /// The server identifier or exact name.
        server: String,
        /// Remove without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Disconnect your personal credential from an MCP server.
    ///
    /// The server and its Bot enablement stay; only your stored credential is
    /// removed. An Admin may instead clear a Space server's retired
    /// Space-shared credential with `--clear-legacy-space`.
    Disconnect {
        /// The server identifier or exact name.
        server: String,
        /// Clear a Space server's retired Space-shared credential instead of
        /// your own personal credential (Admin only).
        #[arg(long)]
        clear_legacy_space: bool,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Manage the OAuth client a remote MCP server signs in with.
    ///
    /// A server that registers clients dynamically needs none; one that does
    /// not asks an Admin to register a client in its console first.
    #[command(name = "oauth")]
    OAuth {
        #[command(subcommand)]
        command: OAuthCommand,
    },
}

/// The `neha mcp oauth` subcommands.
#[derive(Subcommand)]
pub(super) enum OAuthCommand {
    /// Show the OAuth client a server would sign in with, and the Redirect URI
    /// to register at its provider.
    Show {
        /// The server identifier or exact name.
        server: String,
        /// Print the OAuth info as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Configure the OAuth client a server signs in with.
    ///
    /// The client secret comes from NEHA_MCP_OAUTH_SECRET, or from a prompt
    /// that hides it at a terminal; it is never an argument. An empty secret
    /// configures a public client, and `--auth-method none` configures one
    /// without reading or asking for a secret. On a Space server any member
    /// may configure a personal override (`--scope user`); only the Admin
    /// configures the Space's shared app (`--scope space`). The owner of a
    /// personal server configures its client.
    Set {
        /// The server identifier or exact name.
        server: String,
        /// Which client slot to configure: `user` for your own override (or a
        /// personal server's client), `space` for a Space server's shared
        /// client. Admin defaults to `space`; a member defaults to `user`.
        #[arg(long, value_parser = parse_oauth_client_scope, value_name = "SCOPE")]
        scope: Option<McpScope>,
        /// The client identifier the authorization server issued.
        #[arg(long)]
        client_id: String,
        /// The scope the client asks for; omit it to ask for what discovery
        /// names.
        #[arg(long)]
        scopes: Option<String>,
        /// Token endpoint authentication: none, client-secret-basic, or
        /// client-secret-post. Defaults to client-secret-basic when a secret
        /// is supplied, else none.
        #[arg(long, value_enum, value_name = "METHOD")]
        auth_method: Option<OAuthClientAuthMethod>,
        /// Whether to send the protected resource indicator (true or false).
        #[arg(long, value_name = "BOOL", value_parser = parse_mcp_bool_flag)]
        send_resource: Option<bool>,
    },
    /// Remove a server's configured OAuth client and its secret.
    Clear {
        /// The server identifier or exact name.
        server: String,
        /// Which client slot to clear: `user` for your own override (or a
        /// personal server's client), `space` for a Space server's shared
        /// client. Admin defaults to `space`; a member defaults to `user`.
        #[arg(long, value_parser = parse_oauth_client_scope, value_name = "SCOPE")]
        scope: Option<McpScope>,
    },
}

/// Parses an MCP server's scope.
///
/// A server added without `--scope user` belongs to the Space, so `user` is
/// the only value the option spells.
fn parse_mcp_scope(value: &str) -> Result<McpScope> {
    match value {
        "user" => Ok(McpScope::User),
        other => bail!("unknown scope {other:?}; --scope takes user, and the Space is the default"),
    }
}

/// Parses an OAuth client target scope: `user` or `space`.
fn parse_oauth_client_scope(value: &str) -> Result<McpScope> {
    match value {
        "user" => Ok(McpScope::User),
        "space" => Ok(McpScope::Space),
        other => bail!("unknown scope {other:?}; --scope takes user or space"),
    }
}

/// Parses an explicit `true` or `false` command-line value.
fn parse_mcp_bool_flag(raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("expected `true` or `false`, got {raw:?}")),
    }
}

/// Maps the CLI's token-endpoint authentication choice to the record's.
fn oauth_token_auth_method(method: OAuthClientAuthMethod) -> OAuthTokenAuthMethod {
    match method {
        OAuthClientAuthMethod::None => OAuthTokenAuthMethod::None,
        OAuthClientAuthMethod::ClientSecretBasic => OAuthTokenAuthMethod::ClientSecretBasic,
        OAuthClientAuthMethod::ClientSecretPost => OAuthTokenAuthMethod::ClientSecretPost,
    }
}

/// The wire spelling of one token-endpoint authentication method.
fn oauth_auth_method_label(method: OAuthTokenAuthMethod) -> &'static str {
    match method {
        OAuthTokenAuthMethod::None => "none",
        OAuthTokenAuthMethod::ClientSecretBasic => "client_secret_basic",
        OAuthTokenAuthMethod::ClientSecretPost => "client_secret_post",
    }
}

/// Connects, lists, and disconnects MCP servers, and manages their OAuth
/// clients.
pub(super) async fn run(command: McpCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        McpCommand::Add { name, url, scope } => {
            let scope = scope.unwrap_or(McpScope::Space);
            let url = url.trim().to_owned();
            if url.is_empty() {
                bail!(
                    "an MCP server's address is required: an https address, or http on the \
                     Space's own loopback"
                );
            }
            let token = mcp_credential();
            match mcp_add_plan(&name, &url, scope, token) {
                McpAddPlan::Add(arguments) => {
                    let result: McpAddResult =
                        client::command_typed(&credential, CommandCall::McpAdd(arguments)).await?;
                    for line in mcp_add_lines(&result)? {
                        println!("{line}");
                    }
                }
                McpAddPlan::Probe(arguments) => {
                    // A Member may attach a personal credential to an existing
                    // Space server, but an anonymous Space-scoped probe would
                    // be refused before the server is found. Look first so the
                    // existing-server paths never depend on that probe.
                    let list: Vec<McpServer> =
                        client::command_typed(&credential, CommandCall::McpList).await?;
                    match existing_mcp_add(&list, &name, &url)? {
                        ExistingMcpAdd::Connected(row) | ExistingMcpAdd::Keep(row) => {
                            for line in mcp_existing_lines(row) {
                                println!("{line}");
                            }
                        }
                        ExistingMcpAdd::SignIn(server) => {
                            mcp_sign_in(&credential, &name, &url, scope, Some(server)).await?;
                        }
                        ExistingMcpAdd::Probe => {
                            let probe: McpAddResult =
                                client::command_typed(&credential, CommandCall::McpAdd(arguments))
                                    .await?;
                            match anonymous_mcp_add(&probe) {
                                AnonymousMcpAdd::Connected | AnonymousMcpAdd::Keep => {
                                    mcp_register_anonymous(&credential, &name, &url, scope).await?;
                                }
                                AnonymousMcpAdd::SignIn => {
                                    mcp_sign_in(&credential, &name, &url, scope, None).await?;
                                }
                            }
                        }
                    }
                }
            }
        }
        McpCommand::Preview { url, name, json } => {
            let url = url.trim().to_owned();
            if url.is_empty() {
                bail!(
                    "an MCP server's address is required: an https address, or http on the \
                     Space's own loopback"
                );
            }
            let view: McpUrlPreviewView = client::command_typed(
                &credential,
                CommandCall::McpPreviewUrl(McpUrlPreviewRequest {
                    url,
                    name,
                    headers: std::collections::BTreeMap::new(),
                    from_public_directory: false,
                    directory_query: None,
                }),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&view)?);
                return Ok(());
            }
            for line in mcp_preview_lines(&view) {
                println!("{line}");
            }
        }
        McpCommand::List { json } => {
            let list: Vec<McpServer> =
                client::command_typed(&credential, CommandCall::McpList).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            for row in mcp_rows(&list) {
                println!("{row}");
            }
        }
        McpCommand::Tools { server, json } => {
            let server = resolve_mcp(&credential, &server).await?;
            let result: McpToolsResult =
                client::command_typed(&credential, CommandCall::McpTools { server }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                for line in mcp_tools_lines(&result) {
                    println!("{line}");
                }
            }
        }
        McpCommand::Connect {
            server,
            token_stdin,
            token_file,
            json,
        } => {
            let server = resolve_mcp(&credential, &server).await?;
            let token = read_secret(
                "MCP token",
                "NEHA_MCP_TOKEN",
                token_stdin,
                token_file.as_deref(),
            )?;
            let result: McpConnectResult = client::command_typed(
                &credential,
                CommandCall::McpConnect {
                    server,
                    credential: Some(token),
                },
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("{}", mcp_connect_line(&result));
            }
        }
        McpCommand::Remove { server, yes } => {
            let server = resolve_mcp(&credential, &server).await?;
            confirm_destructive(yes, &format!("Remove MCP server {server}?"))?;
            let result: McpRemoveResult =
                client::command_typed(&credential, CommandCall::McpRemove { server }).await?;
            for line in mcp_remove_lines(&result) {
                println!("{line}");
            }
        }
        McpCommand::Disconnect {
            server,
            clear_legacy_space,
            json,
        } => {
            let server = resolve_mcp(&credential, &server).await?;
            let result: McpDisconnectResult = client::command_typed(
                &credential,
                CommandCall::McpDisconnect(McpDisconnect {
                    server,
                    clear_legacy_space,
                }),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                for line in mcp_disconnect_lines(&result, clear_legacy_space) {
                    println!("{line}");
                }
            }
        }
        McpCommand::OAuth { command } => match command {
            OAuthCommand::Show { server, json } => {
                let server = resolve_mcp(&credential, &server).await?;
                let result: McpOAuthInfoResult =
                    client::command_typed(&credential, CommandCall::McpOAuthInfo { server })
                        .await?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&result)?);
                    return Ok(());
                }
                for line in mcp_oauth_show_lines(&result) {
                    println!("{line}");
                }
            }
            OAuthCommand::Set {
                server,
                scope,
                client_id,
                scopes,
                auth_method,
                send_resource,
            } => {
                let server = resolve_mcp(&credential, &server).await?;
                let client_secret = oauth_client_secret_for(auth_method, mcp_oauth_client_secret)?;
                let result: McpOAuthClientResult = client::command_typed(
                    &credential,
                    CommandCall::McpOAuthClientSet {
                        server,
                        scope,
                        client_id,
                        client_secret,
                        scopes,
                        auth_method: auth_method.map(oauth_token_auth_method),
                        send_resource,
                    },
                )
                .await?;
                for line in mcp_oauth_set_lines(&result) {
                    println!("{line}");
                }
            }
            OAuthCommand::Clear { server, scope } => {
                let server = resolve_mcp(&credential, &server).await?;
                let result: McpOAuthClientResult = client::command_typed(
                    &credential,
                    CommandCall::McpOAuthClientClear { server, scope },
                )
                .await?;
                for line in mcp_oauth_clear_lines(&result) {
                    println!("{line}");
                }
            }
        },
    }

    Ok(())
}

/// The lines `neha mcp remove` prints: the removal, and the cleanup its answer
/// still owes or has finished.
fn mcp_remove_lines(result: &McpRemoveResult) -> Vec<String> {
    vec![format!("Removed MCP server {}.", result.name)]
}

/// The line `neha mcp disconnect` prints.
fn mcp_disconnect_lines(result: &McpDisconnectResult, clear_legacy_space: bool) -> Vec<String> {
    if clear_legacy_space {
        vec![format!(
            "Cleared the legacy Space credential for MCP server {}.",
            result.server
        )]
    } else {
        vec![format!(
            "Disconnected your credential from MCP server {}.",
            result.server
        )]
    }
}

/// Formats one remote MCP URL preview for terminal output.
fn mcp_preview_lines(view: &McpUrlPreviewView) -> Vec<String> {
    let mut lines = Vec::new();
    match view.title.as_deref().filter(|title| !title.is_empty()) {
        Some(title) if title != view.name => {
            lines.push(format!(
                "{} ({})",
                escape_text(title),
                escape_text(&view.name)
            ));
        }
        _ => lines.push(escape_text(&view.name)),
    }
    lines.push(format!("url: {}", escape_text(&view.url)));
    if let Some(version) = view.version.as_deref().filter(|v| !v.is_empty()) {
        lines.push(format!("version: {}", escape_text(version)));
    }
    if let Some(description) = view.description.as_deref().filter(|d| !d.is_empty()) {
        lines.push(format!("description: {}", escape_text(description)));
    }
    if let Some(homepage) = view.homepage.as_deref().filter(|h| !h.is_empty()) {
        lines.push(format!("homepage: {}", escape_text(homepage)));
    }
    lines.push(format!(
        "sign-in: {}",
        if view.auth_required {
            "required"
        } else {
            "not required"
        }
    ));
    if let Some(resource) = view.resource_name.as_deref().filter(|r| !r.is_empty()) {
        lines.push(format!("resource: {}", escape_text(resource)));
    }
    if let Some(doc) = view
        .resource_documentation
        .as_deref()
        .filter(|d| !d.is_empty())
    {
        lines.push(format!("documentation: {}", escape_text(doc)));
    }
    lines.push(format!("tools: {}", view.tool_count));
    for tool in &view.tools {
        if tool.description.is_empty() {
            lines.push(format!("  - {}", escape_text(&tool.name)));
        } else {
            lines.push(format!(
                "  - {}: {}",
                escape_text(&tool.name),
                escape_text(&tool.description)
            ));
        }
    }
    if view.tool_count > view.tools.len() {
        let remaining = view.tool_count - view.tools.len();
        let noun = if remaining == 1 { "tool" } else { "tools" };
        lines.push(format!("  and {remaining} more {noun}"));
    }
    lines
}

/// Formats `neha mcp tools` output lines.
fn mcp_tools_lines(result: &McpToolsResult) -> Vec<String> {
    let mut lines = Vec::new();
    if !result.connected {
        let reason = result
            .reason
            .as_deref()
            .filter(|reason| !reason.is_empty())
            .map(|reason| format!(" ({})", escape_text(reason)))
            .unwrap_or_default();
        lines.push(format!(
            "MCP server {} is not connected{reason}.",
            result.server
        ));
    }
    for tool in &result.tools {
        match tool
            .description
            .as_deref()
            .filter(|description| !description.is_empty())
        {
            Some(description) => {
                lines.push(format!(
                    "{}  {}",
                    escape_text(&tool.name),
                    escape_text(description)
                ));
            }
            None => lines.push(escape_text(&tool.name)),
        }
    }
    if result.truncated == Some(true) {
        lines.push("note: tool list truncated by the Space.".to_owned());
    }
    lines
}

/// Formats the confirmation line for `neha mcp connect`.
fn mcp_connect_line(result: &McpConnectResult) -> String {
    let label = result
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .map(|name| format!("{} ({})", result.server, escape_text(name)))
        .unwrap_or_else(|| result.server.to_string());
    let status = if result.connected {
        "connected"
    } else {
        "not connected"
    };
    format!("Updated credential for MCP server {label}: {status}.")
}

/// The lines `neha mcp oauth set` prints: the configuration, and the public
/// half of the client the Space recorded.
fn mcp_oauth_set_lines(result: &McpOAuthClientResult) -> Vec<String> {
    let mut lines = vec![format!(
        "Configured the OAuth client for MCP server {}.",
        result.server
    )];
    lines.push(format!(
        "  client_id: {}",
        escape_text(result.client_id.as_deref().unwrap_or("none"))
    ));
    lines.push(format!("  has_secret: {}", result.has_secret));
    if let Some(method) = result.auth_method {
        lines.push(format!(
            "  auth_method: {}",
            oauth_auth_method_label(method)
        ));
    }
    if let Some(send_resource) = result.send_resource {
        lines.push(format!("  send_resource: {send_resource}"));
    }
    lines.push(format!(
        "  scopes: {}",
        mcp_oauth_scopes_label(result.scopes.as_deref())
    ));
    if let Some(source) = result.source {
        lines.push(format!("  source: {}", mcp_oauth_source_label(source)));
    }

    lines
}

/// The one line `neha mcp oauth clear` prints.
fn mcp_oauth_clear_lines(result: &McpOAuthClientResult) -> Vec<String> {
    vec![format!(
        "Cleared the OAuth client for MCP server {}.",
        result.server
    )]
}

/// The lines `neha mcp oauth show` prints: the redirect URI to register at
/// the provider, whether a sign-in can start, and the client it would use.
fn mcp_oauth_show_lines(result: &McpOAuthInfoResult) -> Vec<String> {
    let mut lines = vec![format!("OAuth client for MCP server {}.", result.server)];
    lines.push(format!("  url: {}", escape_text(&result.url)));
    lines.push(format!("  issuer: {}", escape_text(&result.issuer)));
    lines.push(format!(
        "  redirect_uri: {}",
        escape_text(&result.redirect_uri)
    ));
    lines.push(format!(
        "  registration_supported: {}",
        result.registration_supported
    ));
    lines.push(format!(
        "  client_id_metadata_document_supported: {}",
        result.client_id_metadata_document_supported
    ));
    lines.push(format!("  sign_in_ready: {}", result.sign_in_ready));
    if let Some(reason) = result.reason {
        lines.push(format!("  reason: {}", mcp_oauth_reason_label(reason)));
    }
    match &result.oauth_client {
        Some(client) => {
            lines.push(format!(
                "  oauth_client: {}",
                mcp_oauth_source_label(client.source)
            ));
            lines.push(format!("    client_id: {}", escape_text(&client.client_id)));
            lines.push(format!("    has_secret: {}", client.has_secret));
            lines.push(format!(
                "    auth_method: {}",
                oauth_auth_method_label(client.auth_method)
            ));
            lines.push(format!("    send_resource: {}", client.send_resource));
            lines.push(format!(
                "    scopes: {}",
                mcp_oauth_scopes_label(client.scopes.as_deref())
            ));
        }
        None => lines.push("  oauth_client: none".to_owned()),
    }

    lines
}

/// Where one MCP server's OAuth client configuration came from.
fn mcp_oauth_source_label(source: McpOAuthClientSource) -> &'static str {
    match source {
        McpOAuthClientSource::Space => "space",
        McpOAuthClientSource::User => "user",
        McpOAuthClientSource::Deployment => "deployment",
    }
}

/// Why one MCP server's sign-in cannot start.
fn mcp_oauth_reason_label(reason: McpOAuthInfoReason) -> &'static str {
    match reason {
        McpOAuthInfoReason::ClientRequired => "client_required",
        McpOAuthInfoReason::AuthUnavailable => "auth_unavailable",
    }
}

/// The scopes one configured client asks for: its own, or the discovery
/// default when it names none.
fn mcp_oauth_scopes_label(scopes: Option<&str>) -> String {
    scopes.map_or_else(|| "discovery default".to_owned(), escape_text)
}

/// What one `neha mcp add` sends first: a registration or a read-only
/// anonymous probe.
#[derive(Debug, PartialEq)]
enum McpAddPlan {
    /// Registers the server with the credential the environment carries.
    Add(McpAdd),
    /// Checks whether an HTTP server accepts an anonymous handshake.
    Probe(McpAdd),
}

/// Decides how one `neha mcp add` connects its server.
///
/// A credential argument would outlive the command in a shell history and a
/// process listing, so `NEHA_MCP_TOKEN` is its only source. An HTTP address is
/// first probed without one, so a public server needs no browser.
fn mcp_add_plan(name: &str, url: &str, scope: McpScope, credential: Option<String>) -> McpAddPlan {
    match credential {
        Some(credential) => McpAddPlan::Add(McpAdd {
            name: name.to_owned(),
            url: url.to_owned(),
            scope,
            credential: Some(credential),
            probe_only: false,
        }),
        None => McpAddPlan::Probe(McpAdd {
            name: name.to_owned(),
            url: url.to_owned(),
            scope,
            credential: None,
            probe_only: true,
        }),
    }
}

/// What an anonymous `mcp add` answer asks the CLI to do next.
#[derive(Debug, PartialEq)]
enum AnonymousMcpAdd {
    /// The public server answered the handshake.
    Connected,
    /// The server needs a credential, so the command starts a sign-in.
    SignIn,
    /// The server could not be reached; register it for a later retry.
    Keep,
}

/// Classifies one anonymous `mcp add` answer without trusting its display text.
fn anonymous_mcp_add(result: &McpAddResult) -> AnonymousMcpAdd {
    let (connected, reason, oauth) = match result {
        McpAddResult::Server {
            connected,
            reason,
            oauth,
            ..
        } => (*connected, reason.as_deref(), *oauth),
        McpAddResult::Probe {
            connected,
            reason,
            oauth,
        } => (*connected, reason.as_deref(), *oauth),
    };
    // A server that publishes authorization metadata needs a bearer for its
    // tools even when its anonymous handshake succeeds.
    if oauth == Some(true) {
        return AnonymousMcpAdd::SignIn;
    }
    if connected {
        return AnonymousMcpAdd::Connected;
    }
    if reason == Some("auth_required") {
        return AnonymousMcpAdd::SignIn;
    }
    AnonymousMcpAdd::Keep
}

/// What a tokenless HTTP add does when the Space already lists the server.
#[derive(Debug, PartialEq)]
enum ExistingMcpAdd<'a> {
    /// The registered server is connected; print it without a probe or sign-in.
    Connected(&'a McpServer),
    /// The registered server cannot connect but did not refuse a credential;
    /// keep it and print its state without starting OAuth.
    Keep(&'a McpServer),
    /// The registered server needs the caller's own credential; carry the id
    /// from this listing so sign-in cannot switch to a replacement server.
    SignIn(Id),
    /// No server has this name and address, so probe the endpoint first.
    Probe,
}

/// Classifies the pre-probe `mcp_list` answer for a tokenless HTTP add.
fn existing_mcp_add<'a>(
    list: &'a [McpServer],
    name: &str,
    url: &str,
) -> Result<ExistingMcpAdd<'a>> {
    let Some(row) = existing_server_row(list, name, url)? else {
        return Ok(ExistingMcpAdd::Probe);
    };
    if row.connected {
        return Ok(ExistingMcpAdd::Connected(row));
    }
    if row.reason == Some(McpConnectionReason::AuthRequired) {
        return Ok(ExistingMcpAdd::SignIn(row.server));
    }

    Ok(ExistingMcpAdd::Keep(row))
}

/// The two lines `neha mcp add` prints for a registered server.
fn mcp_add_lines(result: &McpAddResult) -> Result<Vec<String>> {
    let McpAddResult::Server {
        server,
        name,
        url,
        scope,
        user,
        connected,
        ..
    } = result
    else {
        bail!("the Space answered a probe, not a registered server");
    };
    // Space no longer records an addressless add; an answer that predates the
    // retirement may name none, and the command refuses it instead of printing
    // an attach that no longer exists.
    let Some(url) = url.as_deref().filter(|url| !url.is_empty()) else {
        bail!("the Space answered an MCP server with no address");
    };
    let mut lines = vec![format!("Added MCP server {server} ({name}) at {url}.")];
    lines.push(format!(
        "  scope: {}; {}",
        mcp_scope_text(*scope, *user),
        if *connected {
            "connected"
        } else {
            "not connected"
        }
    ));

    Ok(lines)
}

/// The two lines a duplicate public registration prints for the server already
/// in the Space.
fn mcp_existing_lines(result: &McpServer) -> Vec<String> {
    vec![
        format!(
            "MCP server {} ({}) is already registered at {}.",
            result.server,
            result.name,
            result.url.as_deref().unwrap_or_default()
        ),
        format!(
            "  scope: {}; {}",
            mcp_scope_label(result),
            mcp_connection_label(result)
        ),
    ]
}

/// Registers a server after an anonymous probe, or reports the same server if
/// another client registered it first.
async fn mcp_register_anonymous(
    credential: &Credential,
    name: &str,
    url: &str,
    scope: McpScope,
) -> Result<()> {
    let arguments = McpAdd {
        name: name.to_owned(),
        url: url.to_owned(),
        scope,
        credential: None,
        probe_only: false,
    };
    match client::command_typed::<McpAddResult>(credential, CommandCall::McpAdd(arguments)).await {
        Ok(result) => {
            for line in mcp_add_lines(&result)? {
                println!("{line}");
            }
        }
        Err(error) => {
            let list: Vec<McpServer> =
                client::command_typed(credential, CommandCall::McpList).await?;
            let Some(row) = existing_server_row(&list, name, url)? else {
                return Err(error);
            };
            for line in mcp_existing_lines(row) {
                println!("{line}");
            }
        }
    }

    Ok(())
}

/// Runs the existing browser sign-in for one tokenless HTTP add.
async fn mcp_sign_in(
    credential: &Credential,
    name: &str,
    url: &str,
    scope: McpScope,
    existing: Option<Id>,
) -> Result<()> {
    // A tokenless add binds its own loopback receiver before it starts the
    // sign-in: the authorization server then brings the browser back to this
    // command, not to the Space.
    //
    // One deadline covers the optional lookup of a legacy caller, starting the
    // sign-in, waiting for the browser, and finishing the exchange.
    let deadline = tokio::time::Instant::now() + SIGN_IN_TIMEOUT;
    let existing = match existing {
        Some(server) => Some(server),
        None => mcp_existing_server(credential, name, url, deadline).await?,
    };
    let receiver = SignInReceiver::bind().await?;
    let start = mcp_sign_in_start(name, url, scope, receiver.redirect_uri(), existing);
    // An existing server takes the caller's own credential; a new server keeps
    // the scope the command asked for.
    let reported_scope = if existing.is_some() {
        McpScope::User
    } else {
        scope
    };
    sign_in::run(
        credential,
        deadline,
        start,
        name,
        url,
        reported_scope,
        receiver,
    )
    .await
    .map_err(loopback_sign_in_error)
}

/// The fixed error a terminal sign-in reports when the authorization server
/// requires a Client ID Metadata Document.
///
/// A terminal flow returns the browser to this command's loopback receiver, so
/// it cannot use the Space's public Client ID Metadata Document even when the
/// Space serves one at a public HTTPS origin. The Space's own refusal names the
/// public HTTPS origin a browser sign-in needs; the command reports the
/// loopback limit and the two ways forward instead.
const CLIENT_METADATA_LOOPBACK_ERROR: &str = "the authorization server requires a Client ID \
     Metadata Document, which a terminal sign-in cannot use because its callback is on loopback; \
     configure an OAuth client for the server with `neha mcp oauth set`, or sign in from the Space \
     in a browser";

/// Rewrites the Space's refusal of a terminal sign-in whose authorization
/// server requires a Client ID Metadata Document.
///
/// The Space refuses any flow without a Client ID Metadata Document origin,
/// which also covers a browser sign-in on a Space with no public HTTPS origin.
/// A terminal sign-in always has a loopback callback, so in this command the
/// refusal means the loopback callback cannot use a Client ID Metadata
/// Document, not that the Space lacks a public origin.
fn loopback_sign_in_error(error: anyhow::Error) -> anyhow::Error {
    let Some(refusal) = error.downcast_ref::<client::SpaceRefusal>() else {
        return error;
    };
    if refusal.message != CLIENT_METADATA_ORIGIN_REQUIRED {
        return error;
    }

    anyhow::Error::new(client::SpaceRefusal {
        code: refusal.code.clone(),
        message: CLIENT_METADATA_LOOPBACK_ERROR.to_owned(),
    })
}

/// The server a tokenless `neha mcp add` names, when the Space already holds it.
///
/// A sign-in attaches the caller's credential to the server the Space already
/// holds under the same name and address; it never registers a second server
/// under that name, so a name held at another address is a refusal. The list is
/// one step of the sign-in, so it is bounded by the sign-in's deadline like the
/// commands that follow it.
async fn mcp_existing_server(
    credential: &Credential,
    name: &str,
    url: &str,
    deadline: tokio::time::Instant,
) -> Result<Option<Id>> {
    let list: Vec<McpServer> =
        sign_in::sign_in_command(credential, deadline, CommandCall::McpList).await?;
    existing_server(&list, name, url)
}

/// Reads the server a `mcp_list` answer holds under `name`.
fn existing_server_row<'a>(
    list: &'a [McpServer],
    name: &str,
    url: &str,
) -> Result<Option<&'a McpServer>> {
    let Some(row) = list.iter().find(|row| row.name == name) else {
        return Ok(None);
    };
    if row.url.as_deref() != Some(url.trim()) {
        bail!("the Space already holds an MCP server named {name:?} at another address");
    }
    Ok(Some(row))
}

/// Reads the identifier of the server a `mcp_list` answer holds under `name`.
fn existing_server(list: &[McpServer], name: &str, url: &str) -> Result<Option<Id>> {
    Ok(existing_server_row(list, name, url)?.map(|row| row.server))
}

/// One row per MCP server: server, name, scope, who connected it, how the
/// Space reaches it, and connection state.
fn mcp_rows(list: &[McpServer]) -> Vec<String> {
    list.iter().map(mcp_row).collect()
}

/// Formats one MCP server as a single line.
fn mcp_row(server: &McpServer) -> String {
    format!(
        "{}  {}  {}  by {}  {}  {}",
        server.server,
        server.name,
        mcp_scope_label(server),
        server.by,
        mcp_reach_label(server),
        mcp_connection_label(server)
    )
}

/// The way one MCP server view is reached: an HTTP server's address, or a
/// stdio server's transport and command line.
///
/// Every field the package supplies is escaped: a command, an argument, or an
/// address may hold a newline or a terminal escape, and the row must stay one
/// line the reader's terminal cannot rewrite.
pub(super) fn mcp_reach_label(server: &McpServer) -> String {
    if server.transport != Some(McpTransport::Stdio) {
        return escape_text(server.url.as_deref().unwrap_or_default());
    }
    let mut line = String::from("stdio");
    if let Some(command) = server.command.as_deref() {
        line.push(' ');
        line.push_str(&escape_text(command));
    }
    if let Some(arguments) = server.args.as_ref() {
        for argument in arguments {
            line.push(' ');
            line.push_str(&escape_text(argument));
        }
    }
    line
}

/// The scope of one MCP server view: the Space, or the User who connected it.
fn mcp_scope_label(server: &McpServer) -> String {
    mcp_scope_text(server.scope, server.user)
}

/// Names where one MCP server's credential belongs: the Space, or the User who
/// connected it.
pub(super) fn mcp_scope_text(scope: McpScope, user: Option<Id>) -> String {
    match (scope, user) {
        (McpScope::User, Some(user)) => format!("user {user}"),
        (McpScope::User, None) => "user".to_owned(),
        (McpScope::Space, _) => "space".to_owned(),
    }
}

/// Whether one MCP server view says the Space reached the server.
fn mcp_connection_label(server: &McpServer) -> &'static str {
    if server.connected {
        "connected"
    } else {
        "not connected"
    }
}

/// The credential an `mcp add` sends, which only the environment carries.
///
/// A credential argument would outlive the command in a shell history and a
/// process listing, so `NEHA_MCP_TOKEN` is its only source. An HTTP add probes
/// anonymously first; `mcp connect` reads its credential through the shared
/// secret flags instead.
fn mcp_credential() -> Option<String> {
    std::env::var("NEHA_MCP_TOKEN")
        .ok()
        .filter(|token| !token.is_empty())
}

/// The OAuth client secret a `mcp oauth set` sends, when the client has one.
///
/// The secret comes from `NEHA_MCP_OAUTH_SECRET`, or from a prompt that hides
/// it at a terminal; it never comes from an argument, which would outlive the
/// command in a shell history and a process listing. An empty value configures
/// a public client, so a non-interactive run with no secret sets the variable
/// to an empty string.
fn mcp_oauth_client_secret() -> Result<Option<VaultSecret>> {
    let secret = match std::env::var("NEHA_MCP_OAUTH_SECRET") {
        Ok(secret) => secret,
        Err(std::env::VarError::NotPresent) => {
            if !std::io::stdin().is_terminal() {
                bail!(
                    "an OAuth client secret needs NEHA_MCP_OAUTH_SECRET when stdin is not a \
                     terminal; set it empty to configure a public client"
                );
            }
            rpassword::prompt_password("OAuth client secret: ")
                .context("cannot read the OAuth client secret")?
        }
        Err(error) => bail!("NEHA_MCP_OAUTH_SECRET is not usable: {error}"),
    };
    Ok(oauth_client_secret(secret))
}

/// The client secret one `mcp oauth set` sends for the chosen authentication
/// method.
///
/// An explicit `none` method configures a public client, so the command reads
/// no secret from `NEHA_MCP_OAUTH_SECRET` and asks for none: a stale
/// environment value must not be attached to a public client. A confidential
/// method, or an omitted one whose historical default depends on the secret,
/// reads the secret as before.
fn oauth_client_secret_for(
    auth_method: Option<OAuthClientAuthMethod>,
    read_secret: impl FnOnce() -> Result<Option<VaultSecret>>,
) -> Result<Option<VaultSecret>> {
    if matches!(auth_method, Some(OAuthClientAuthMethod::None)) {
        return Ok(None);
    }

    read_secret()
}

/// The secret one `mcp oauth set` sends: an empty value configures a public
/// client, which authenticates with its identifier alone.
fn oauth_client_secret(secret: String) -> Option<VaultSecret> {
    (!secret.is_empty()).then(|| VaultSecret::from(secret))
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory as _, Parser as _};
    use neha::id::Id;
    use neha::plugin::{McpUrlPreviewView, UrlToolView};
    use neha::record::{McpScope, McpTransport, OAuthTokenAuthMethod};
    use neha::surface::{CommandCall, McpAdd, McpSignInStart};
    use neha_space::oauth::CLIENT_METADATA_ORIGIN_REQUIRED;
    use neha_space_api::responses::{
        McpAddResult, McpConnectionReason, McpDisconnectResult, McpOAuthClientResult,
        McpOAuthClientSource, McpOAuthClientView, McpOAuthInfoReason, McpOAuthInfoResult,
        McpRemoveResult, McpServer,
    };

    use crate::cli::{Cli, Top};

    use super::sign_in::mcp_sign_in_start;
    use super::{
        AnonymousMcpAdd, CLIENT_METADATA_LOOPBACK_ERROR, ExistingMcpAdd, McpAddPlan, McpCommand,
        OAuthClientAuthMethod, OAuthCommand, anonymous_mcp_add, existing_mcp_add, existing_server,
        existing_server_row, loopback_sign_in_error, mcp_add_lines, mcp_add_plan,
        mcp_disconnect_lines, mcp_existing_lines, mcp_oauth_clear_lines, mcp_oauth_client_secret,
        mcp_oauth_set_lines, mcp_oauth_show_lines, mcp_preview_lines, mcp_remove_lines, mcp_row,
        mcp_rows, oauth_client_secret, oauth_client_secret_for,
    };

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn mcp_preview_parses_and_formats_public_and_protected_servers() {
        let Top::Mcp {
            command: McpCommand::Preview { url, name, json },
        } = parse(&[
            "mcp",
            "preview",
            "https://mcp.example.com/mcp",
            "--name",
            "docs",
            "--json",
        ])
        else {
            panic!("expected mcp preview");
        };
        assert_eq!(url, "https://mcp.example.com/mcp");
        assert_eq!(name.as_deref(), Some("docs"));
        assert!(json);

        let lines = mcp_preview_lines(&McpUrlPreviewView {
            url: "https://mcp.example.com/mcp".to_owned(),
            name: "docs".to_owned(),
            title: Some("Example Docs".to_owned()),
            description: Some("Read documentation.".to_owned()),
            version: Some("1.0.0".to_owned()),
            homepage: Some("https://example.com".to_owned()),
            auth_required: false,
            tools: vec![UrlToolView {
                name: "search".to_owned(),
                description: "Search docs".to_owned(),
            }],
            tool_count: 1,
            resource_name: None,
            resource_documentation: None,
        });
        assert!(lines.contains(&"Example Docs (docs)".to_owned()));
        assert!(lines.contains(&"sign-in: not required".to_owned()));
        assert!(lines.contains(&"tools: 1".to_owned()));
        assert!(lines.contains(&"  - search: Search docs".to_owned()));
        assert!(!lines.iter().any(|line| line.contains("more tools")));

        let truncated_lines = mcp_preview_lines(&McpUrlPreviewView {
            url: "https://mcp.example.com/mcp".to_owned(),
            name: "docs".to_owned(),
            title: None,
            description: None,
            version: None,
            homepage: None,
            auth_required: false,
            tools: vec![UrlToolView {
                name: "search".to_owned(),
                description: "Search docs".to_owned(),
            }],
            tool_count: 50,
            resource_name: None,
            resource_documentation: None,
        });
        assert!(truncated_lines.contains(&"tools: 50".to_owned()));
        assert!(truncated_lines.contains(&"  and 49 more tools".to_owned()));

        let one_more_lines = mcp_preview_lines(&McpUrlPreviewView {
            url: "https://mcp.example.com/mcp".to_owned(),
            name: "docs".to_owned(),
            title: None,
            description: None,
            version: None,
            homepage: None,
            auth_required: false,
            tools: vec![UrlToolView {
                name: "search".to_owned(),
                description: "Search docs".to_owned(),
            }],
            tool_count: 2,
            resource_name: None,
            resource_documentation: None,
        });
        assert!(one_more_lines.contains(&"  and 1 more tool".to_owned()));

        let protected_lines = mcp_preview_lines(&McpUrlPreviewView {
            url: "https://private.example.com/mcp".to_owned(),
            name: "private-api".to_owned(),
            title: None,
            description: None,
            version: None,
            homepage: None,
            auth_required: true,
            tools: Vec::new(),
            tool_count: 0,
            resource_name: Some("Private MCP".to_owned()),
            resource_documentation: Some("https://private.example.com/docs".to_owned()),
        });
        assert!(protected_lines.contains(&"private-api".to_owned()));
        assert!(protected_lines.contains(&"sign-in: required".to_owned()));
        assert!(protected_lines.contains(&"resource: Private MCP".to_owned()));
        assert!(
            protected_lines.contains(&"documentation: https://private.example.com/docs".to_owned())
        );
        assert!(protected_lines.contains(&"tools: 0".to_owned()));
    }

    #[test]
    fn mcp_disconnect_parses_and_formats() {
        match parse(&["mcp", "disconnect", "s1"]) {
            Top::Mcp {
                command:
                    McpCommand::Disconnect {
                        server,
                        clear_legacy_space,
                        json,
                    },
            } => {
                assert_eq!(server, "s1");
                assert!(!clear_legacy_space);
                assert!(!json);
            }
            _ => panic!("mcp disconnect did not parse"),
        }
        match parse(&["mcp", "disconnect", "s1", "--clear-legacy-space", "--json"]) {
            Top::Mcp {
                command:
                    McpCommand::Disconnect {
                        server,
                        clear_legacy_space,
                        json,
                    },
            } => {
                assert_eq!(server, "s1");
                assert!(clear_legacy_space);
                assert!(json);
            }
            _ => panic!("mcp disconnect flags did not parse"),
        }
        let server = Id::new();
        let result = McpDisconnectResult {
            server,
            user: Id::new(),
        };
        assert_eq!(
            mcp_disconnect_lines(&result, false),
            vec![format!(
                "Disconnected your credential from MCP server {server}."
            )]
        );
        assert_eq!(
            mcp_disconnect_lines(&result, true),
            vec![format!(
                "Cleared the legacy Space credential for MCP server {server}."
            )]
        );
    }

    /// One MCP server with every field a row reads, in the HTTP state.
    fn server(name: &str) -> McpServer {
        McpServer {
            server: Id::new(),
            name: name.to_owned(),
            transport: Some(McpTransport::StreamableHttp),
            url: Some("https://mcp.example.com/mcp".to_owned()),
            command: None,
            args: None,
            env: None,
            cwd: None,
            data_cwd: None,
            scope: McpScope::Space,
            user: None,
            by: Id::new(),
            by_name: "Ada".to_owned(),
            plugin: None,
            connected: true,
            credential: None,
            reason: None,
            oauth_client: None,
            space_oauth_client: None,
            legacy_space_credential: false,
        }
    }

    /// One anonymous `mcp add` answer for a registered server.
    fn added(name: &str, connected: bool, reason: Option<&str>) -> McpAddResult {
        McpAddResult::Server {
            server: Id::new(),
            name: name.to_owned(),
            url: Some("https://mcp.example.com/mcp".to_owned()),
            scope: McpScope::Space,
            user: None,
            by: Id::new(),
            connected,
            reason: reason.map(str::to_owned),
            oauth: None,
        }
    }

    /// One configured OAuth client's public half.
    fn oauth_client(
        client_id: &str,
        has_secret: bool,
        scopes: Option<&str>,
        source: McpOAuthClientSource,
    ) -> McpOAuthClientView {
        McpOAuthClientView {
            client_id: client_id.to_owned(),
            has_secret,
            auth_method: if has_secret {
                OAuthTokenAuthMethod::ClientSecretBasic
            } else {
                OAuthTokenAuthMethod::None
            },
            send_resource: true,
            scopes: scopes.map(str::to_owned),
            source,
            generation: None,
        }
    }

    /// One `mcp_oauth_info` answer for a server that registers no client
    /// dynamically.
    fn oauth_info(oauth_client: Option<McpOAuthClientView>) -> McpOAuthInfoResult {
        let sign_in_ready = oauth_client.is_some();
        McpOAuthInfoResult {
            server: Id::new(),
            url: "https://mcp.example.com/mcp".to_owned(),
            issuer: "https://auth.example.com".to_owned(),
            redirect_uri: "https://neha.example.com/api/mcp/signin/key/callback".to_owned(),
            registration_supported: false,
            client_id_metadata_document_supported: false,
            scopes_supported: vec!["https://mail.example.com/read".to_owned()],
            oauth_client,
            space_oauth_client: None,
            sign_in_ready,
            reason: (!sign_in_ready).then_some(McpOAuthInfoReason::ClientRequired),
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_mcp_commands_parse() {
        match parse(&["mcp", "add", "weather", "https://mcp.example.com/mcp"]) {
            Top::Mcp {
                command: McpCommand::Add { name, url, scope },
            } => {
                assert_eq!(name, "weather");
                assert_eq!(url, "https://mcp.example.com/mcp");
                assert_eq!(scope.unwrap_or(McpScope::Space), McpScope::Space);
            }
            _ => panic!("mcp add did not parse"),
        }
        match parse(&[
            "mcp",
            "add",
            "weather",
            "https://mcp.example.com/mcp",
            "--scope",
            "user",
        ]) {
            Top::Mcp {
                command: McpCommand::Add { scope, .. },
            } => assert_eq!(scope, Some(McpScope::User)),
            _ => panic!("mcp add --scope user did not parse"),
        }
        assert!(matches!(
            parse(&["mcp", "list"]),
            Top::Mcp {
                command: McpCommand::List { json: false }
            }
        ));
        let server = Id::new();
        let server_text = server.to_string();
        match parse(&["mcp", "remove", server_text.as_str()]) {
            Top::Mcp {
                command:
                    McpCommand::Remove {
                        server: shown,
                        yes: false,
                    },
            } => assert_eq!(shown, server_text),
            _ => panic!("mcp remove did not parse"),
        }
        match parse(&[
            "mcp",
            "oauth",
            "set",
            server_text.as_str(),
            "--client-id",
            "client-1",
            "--auth-method",
            "client-secret-post",
            "--send-resource",
            "false",
        ]) {
            Top::Mcp {
                command:
                    McpCommand::OAuth {
                        command:
                            OAuthCommand::Set {
                                auth_method,
                                send_resource,
                                ..
                            },
                    },
            } => {
                assert_eq!(auth_method, Some(OAuthClientAuthMethod::ClientSecretPost));
                assert_eq!(send_resource, Some(false));
            }
            _ => panic!("mcp oauth set --auth-method did not parse"),
        }
        for (args, expected) in [
            (
                vec![
                    "mcp",
                    "oauth",
                    "set",
                    server_text.as_str(),
                    "--scope",
                    "user",
                    "--client-id",
                    "client-1",
                ],
                McpScope::User,
            ),
            (
                vec![
                    "mcp",
                    "oauth",
                    "clear",
                    server_text.as_str(),
                    "--scope",
                    "space",
                ],
                McpScope::Space,
            ),
        ] {
            match parse(&args) {
                Top::Mcp {
                    command:
                        McpCommand::OAuth {
                            command:
                                OAuthCommand::Set { scope, .. } | OAuthCommand::Clear { scope, .. },
                        },
                } => assert_eq!(scope, Some(expected), "{args:?}"),
                _ => panic!("mcp oauth --scope did not parse: {args:?}"),
            }
        }
        for line in [
            vec!["mcp", "remove"],
            vec!["mcp", "add", "weather"],
            vec![
                "mcp",
                "add",
                "weather",
                "https://mcp.example.com/mcp",
                "--scope",
                "space",
            ],
            vec![
                "mcp",
                "oauth",
                "set",
                server_text.as_str(),
                "--scope",
                "everyone",
                "--client-id",
                "client-1",
            ],
            vec![
                "mcp",
                "oauth",
                "clear",
                server_text.as_str(),
                "--scope",
                "everyone",
            ],
        ] {
            let refused = Cli::try_parse_from(std::iter::once("neha").chain(line.iter().copied()));
            assert!(refused.is_err(), "{line:?} must be refused");
        }
    }

    #[test]
    fn mcp_rows_show_the_server_scope_reach_and_connection() {
        let public = server("weather");
        let public_id = public.server;
        let public_by = public.by;
        let mut local = server("notes");
        let local_id = local.server;
        local.by = public_by;
        local.transport = Some(McpTransport::Stdio);
        local.url = None;
        local.command = Some("./bin/notes".to_owned());
        local.args = Some(vec![
            "--root".to_owned(),
            "${PLUGIN_DATA}".to_owned(),
            "--label".to_owned(),
            "My notes".to_owned(),
        ]);
        local.connected = false;
        let mut mine = server("mine");
        let mine_id = mine.server;
        let user = Id::new();
        mine.url = Some("http://127.0.0.1:9000/mcp".to_owned());
        mine.scope = McpScope::User;
        mine.user = Some(user);
        mine.by = user;
        mine.connected = false;
        assert_eq!(
            mcp_rows(&[public, local, mine]),
            vec![
                format!(
                    "{public_id}  weather  space  by {public_by}  https://mcp.example.com/mcp  connected"
                ),
                format!(
                    "{local_id}  notes  space  by {public_by}  stdio ./bin/notes --root ${{PLUGIN_DATA}} --label My notes  not connected"
                ),
                format!(
                    "{mine_id}  mine  user {user}  by {user}  http://127.0.0.1:9000/mcp  not connected"
                ),
            ]
        );
        // A row written before the transport was named still reads as an
        // address, and a stdio row without arguments prints its command alone.
        let mut bare = server("bare");
        bare.server = public_id;
        bare.transport = None;
        bare.url = Some("https://x/".to_owned());
        bare.by = public_by;
        assert_eq!(
            mcp_row(&bare),
            format!("{public_id}  bare  space  by {public_by}  https://x/  connected")
        );
        let mut solo = server("solo");
        solo.server = local_id;
        solo.by = public_by;
        solo.transport = Some(McpTransport::Stdio);
        solo.url = None;
        solo.command = Some("./bin/solo".to_owned());
        assert_eq!(
            mcp_row(&solo),
            format!("{local_id}  solo  space  by {public_by}  stdio ./bin/solo  connected")
        );
        assert_eq!(mcp_rows(&[]), Vec::<String>::new());
    }

    #[test]
    fn mcp_rows_escape_the_package_controlled_reach_fields() {
        let mut notes = server("notes");
        notes.server = Id::new();
        notes.transport = Some(McpTransport::Stdio);
        notes.url = None;
        notes.command = Some("./bin/no\ntes".to_owned());
        notes.args = Some(vec![
            "--title".to_owned(),
            "a\nb\u{001b}[2Jc\\d".to_owned(),
            "\u{0007}bell".to_owned(),
        ]);
        notes.by = Id::new();
        let notes_id = notes.server;
        let row = mcp_row(&notes);
        assert_eq!(
            row,
            format!(
                "{notes_id}  notes  space  by {}  stdio ./bin/no\\ntes --title a\\nb\\u{{001b}}[2Jc\\\\d \\u{{0007}}bell  connected",
                notes.by
            )
        );
        assert!(
            row.chars().all(|ch| !ch.is_control()),
            "no raw control character reaches the terminal: {row:?}"
        );

        // An address is package data too, and an ordinary one is unchanged.
        let mut web = server("web");
        web.server = Id::new();
        web.url = Some("https://x/\u{001b}[2J\\".to_owned());
        let web_id = web.server;
        assert_eq!(
            mcp_row(&web),
            format!(
                "{web_id}  web  space  by {}  https://x/\\u{{001b}}[2J\\\\  connected",
                web.by
            )
        );
        let mut docs = server("docs");
        docs.url = Some("https://x/mcp".to_owned());
        let docs_id = docs.server;
        assert_eq!(
            mcp_row(&docs),
            format!(
                "{docs_id}  docs  space  by {}  https://x/mcp  connected",
                docs.by
            )
        );
    }

    #[test]
    fn an_mcp_removal_reports_the_removed_server() {
        assert_eq!(
            mcp_remove_lines(&McpRemoveResult {
                server: Id::new(),
                name: "weather".to_owned(),
                user: Id::new(),
            }),
            vec!["Removed MCP server weather.".to_owned()]
        );
    }

    #[test]
    fn an_mcp_add_sends_the_environment_token_or_probes_anonymously() {
        // The environment's token connects at once, as it did before the
        // browser sign-in existed.
        assert_eq!(
            mcp_add_plan(
                "weather",
                "https://mcp.example.com/mcp",
                McpScope::Space,
                Some("secret".to_owned()),
            ),
            McpAddPlan::Add(McpAdd {
                name: "weather".to_owned(),
                url: "https://mcp.example.com/mcp".to_owned(),
                scope: McpScope::Space,
                credential: Some("secret".to_owned()),
                probe_only: false,
            })
        );

        // Without one an HTTP address is probed anonymously. Only an
        // auth_required answer starts the browser sign-in.
        assert_eq!(
            mcp_add_plan("weather", "http://127.0.0.1:9000/mcp", McpScope::User, None),
            McpAddPlan::Probe(McpAdd {
                name: "weather".to_owned(),
                url: "http://127.0.0.1:9000/mcp".to_owned(),
                scope: McpScope::User,
                credential: None,
                probe_only: true,
            })
        );
    }

    #[test]
    fn an_anonymous_mcp_add_that_connects_prints_the_added_lines() {
        let user = Id::new();
        let result = McpAddResult::Server {
            server: Id::new(),
            name: "context7".to_owned(),
            url: Some("https://mcp.example.com/mcp".to_owned()),
            scope: McpScope::User,
            user: Some(user),
            by: user,
            connected: true,
            reason: None,
            oauth: None,
        };
        let McpAddResult::Server { server, .. } = result else {
            unreachable!()
        };

        assert_eq!(
            anonymous_mcp_add(&McpAddResult::Probe {
                connected: true,
                reason: None,
                oauth: None,
            }),
            AnonymousMcpAdd::Connected
        );
        assert_eq!(
            mcp_add_lines(&result).unwrap(),
            vec![
                format!("Added MCP server {server} (context7) at https://mcp.example.com/mcp."),
                format!("  scope: user {user}; connected"),
            ]
        );
    }

    #[test]
    fn an_anonymous_mcp_add_that_requires_auth_starts_a_sign_in() {
        let result = McpAddResult::Probe {
            connected: false,
            reason: Some("auth_required".to_owned()),
            oauth: None,
        };
        assert_eq!(anonymous_mcp_add(&result), AnonymousMcpAdd::SignIn);

        // A server that answers the handshake and publishes authorization
        // metadata still needs a sign-in: its tools refuse an anonymous call.
        let published = McpAddResult::Probe {
            connected: true,
            reason: None,
            oauth: Some(true),
        };
        assert_eq!(anonymous_mcp_add(&published), AnonymousMcpAdd::SignIn);
    }

    #[test]
    fn an_anonymous_mcp_add_that_cannot_connect_still_registers() {
        for reason in ["unreachable", "failed"] {
            assert_eq!(
                anonymous_mcp_add(&McpAddResult::Probe {
                    connected: false,
                    reason: Some(reason.to_owned()),
                    oauth: None,
                }),
                AnonymousMcpAdd::Keep,
                "{reason} still registers the server for a later retry"
            );
            let result = added("broken", false, Some(reason));
            assert_eq!(
                mcp_add_lines(&result).unwrap(),
                vec![
                    format!(
                        "Added MCP server {} (broken) at https://mcp.example.com/mcp.",
                        match &result {
                            McpAddResult::Server { server, .. } => *server,
                            McpAddResult::Probe { .. } => unreachable!(),
                        }
                    ),
                    "  scope: space; not connected".to_owned(),
                ]
            );
        }
    }

    #[test]
    fn an_existing_public_server_is_reported_without_a_sign_in() {
        let public = server("context7");
        let public_id = public.server;
        let list = vec![public];
        let row = existing_server_row(&list, "context7", "https://mcp.example.com/mcp")
            .unwrap()
            .expect("the public server is already registered");
        assert_eq!(
            existing_mcp_add(&list, "context7", "https://mcp.example.com/mcp").unwrap(),
            ExistingMcpAdd::Connected(row)
        );
        assert_eq!(
            mcp_existing_lines(row),
            vec![
                format!(
                    "MCP server {public_id} (context7) is already registered at https://mcp.example.com/mcp."
                ),
                "  scope: space; connected".to_owned(),
            ]
        );
    }

    #[test]
    fn an_existing_auth_required_server_keeps_its_identity_through_sign_in() {
        let mut private = server("private");
        private.connected = false;
        private.reason = Some(McpConnectionReason::AuthRequired);
        let server_id = private.server;
        let list = vec![private];

        assert_eq!(
            existing_mcp_add(&list, "private", "https://mcp.example.com/mcp").unwrap(),
            ExistingMcpAdd::SignIn(server_id)
        );

        // If the server disappears after the list, sign-in still names that
        // exact id. The Space refuses the missing server; the CLI has no
        // name/url/scope fallback that could register a replacement.
        let redirect = "http://127.0.0.1:4711/callback";
        assert_eq!(
            mcp_sign_in_start(
                "private",
                "https://mcp.example.com/mcp",
                McpScope::Space,
                redirect,
                Some(server_id),
            ),
            McpSignInStart {
                server: Some(server_id),
                name: None,
                url: None,
                scope: None,
                redirect_uri: Some(redirect.to_owned()),
            }
        );
    }

    #[test]
    fn an_existing_unreachable_server_is_reported_without_a_sign_in() {
        for reason in [
            McpConnectionReason::Unreachable,
            McpConnectionReason::Failed,
        ] {
            let mut broken = server("broken");
            broken.connected = false;
            broken.reason = Some(reason);
            let broken_id = broken.server;
            let list = vec![broken];
            let row = existing_server_row(&list, "broken", "https://mcp.example.com/mcp")
                .unwrap()
                .expect("the unconnected server is already registered");

            assert_eq!(
                existing_mcp_add(&list, "broken", "https://mcp.example.com/mcp").unwrap(),
                ExistingMcpAdd::Keep(row),
                "{reason:?} must not start OAuth"
            );
            assert_eq!(
                mcp_existing_lines(row),
                vec![
                    format!(
                        "MCP server {broken_id} (broken) is already registered at https://mcp.example.com/mcp."
                    ),
                    "  scope: space; not connected".to_owned(),
                ]
            );
        }
    }

    #[test]
    fn a_new_server_is_probed_only_after_the_list_misses() {
        let list = vec![server("other")];
        assert_eq!(
            existing_mcp_add(&list, "context7", "https://mcp.example.com/mcp").unwrap(),
            ExistingMcpAdd::Probe
        );
    }

    #[test]
    fn an_mcp_add_answer_without_an_address_is_refused() {
        // A recorded answer from before the stdio retirement still decodes:
        // its `url` is null. The CLI refuses it instead of printing an attach
        // that no longer exists.
        let server = Id::new();
        let by = Id::new();
        let result: McpAddResult = serde_json::from_value(serde_json::json!({
            "server": server,
            "name": "local",
            "url": null,
            "scope": "space",
            "user": by,
            "by": by,
            "connected": true,
        }))
        .expect("a historical attach answer has no address");
        let error = mcp_add_lines(&result).unwrap_err().to_string();
        assert!(error.contains("no address"), "{error}");
    }

    #[test]
    fn an_mcp_add_requires_an_address_and_its_help_states_it() {
        let Top::Mcp {
            command: McpCommand::Add { name, url, .. },
        } = parse(&["mcp", "add", "docs", "https://docs.example.com/mcp"])
        else {
            panic!("`mcp add <name> <url>` parses");
        };
        assert_eq!(name, "docs");
        assert_eq!(url, "https://docs.example.com/mcp");

        let error = match Cli::try_parse_from(["neha", "mcp", "add", "local"]) {
            Ok(_) => panic!("`mcp add` without an address must be refused"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("URL"), "{error}");

        // The help says the address is required and never offers an attach.
        let mut cli = Cli::command();
        let mcp = cli.find_subcommand_mut("mcp").expect("an mcp command");
        let add = mcp.find_subcommand_mut("add").expect("an mcp add command");
        let help = add
            .render_long_help()
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            help.contains("address it speaks Streamable HTTP at"),
            "{help}"
        );
        assert!(!help.contains("stdio"), "{help}");
        assert!(!help.contains("omit it"), "{help}");
    }

    #[test]
    fn an_existing_mcp_server_is_matched_by_name_and_address() {
        let mut notes = server("notes");
        let notes_id = notes.server;
        notes.url = Some("http://127.0.0.1:9000/mcp".to_owned());
        let list = vec![server("weather"), notes];

        // The same name and address is the server the sign-in attaches to; the
        // command line's address is trimmed like the Space trims it.
        assert_eq!(
            existing_server(&list, "notes", "http://127.0.0.1:9000/mcp").unwrap(),
            Some(notes_id)
        );
        assert_eq!(
            existing_server(&list, "notes", " http://127.0.0.1:9000/mcp ").unwrap(),
            Some(notes_id)
        );

        // A name the Space does not hold starts a new server.
        assert_eq!(
            existing_server(&list, "docs", "http://127.0.0.1:9001/mcp").unwrap(),
            None
        );

        // A name held at another address is a refusal: the sign-in would
        // attach to a server the command did not name.
        let error = existing_server(&list, "weather", "https://other.example.com/mcp")
            .unwrap_err()
            .to_string();
        assert!(error.contains("already holds"), "{error}");
        assert!(error.contains("weather"), "{error}");
    }

    #[test]
    fn the_mcp_oauth_commands_parse() {
        let server = Id::new();
        let server_text = server.to_string();
        match parse(&["mcp", "oauth", "show", server_text.as_str()]) {
            Top::Mcp {
                command:
                    McpCommand::OAuth {
                        command:
                            OAuthCommand::Show {
                                server: shown,
                                json: false,
                            },
                    },
            } => assert_eq!(shown, server_text),
            _ => panic!("mcp oauth show did not parse"),
        }
        match parse(&[
            "mcp",
            "oauth",
            "set",
            server_text.as_str(),
            "--client-id",
            "client.example.com",
            "--scopes",
            "mail.readonly",
        ]) {
            Top::Mcp {
                command:
                    McpCommand::OAuth {
                        command:
                            OAuthCommand::Set {
                                server: shown,
                                client_id,
                                scopes,
                                auth_method,
                                send_resource,
                                ..
                            },
                    },
            } => {
                assert_eq!(shown, server_text);
                assert_eq!(client_id, "client.example.com");
                assert_eq!(scopes.as_deref(), Some("mail.readonly"));
                assert_eq!(auth_method, None);
                assert_eq!(send_resource, None);
            }
            _ => panic!("mcp oauth set did not parse"),
        }
        match parse(&[
            "mcp",
            "oauth",
            "set",
            server_text.as_str(),
            "--client-id",
            "client.example.com",
        ]) {
            Top::Mcp {
                command:
                    McpCommand::OAuth {
                        command: OAuthCommand::Set { scopes, .. },
                    },
            } => assert_eq!(scopes, None, "an omitted scope asks for discovery's"),
            _ => panic!("mcp oauth set without --scopes did not parse"),
        }
        match parse(&["mcp", "oauth", "clear", server_text.as_str()]) {
            Top::Mcp {
                command:
                    McpCommand::OAuth {
                        command: OAuthCommand::Clear { server: shown, .. },
                    },
            } => assert_eq!(shown, server_text),
            _ => panic!("mcp oauth clear did not parse"),
        }

        // The secret is never an argument: it would outlive the command in a
        // shell history and a process listing.
        for line in [
            vec!["mcp", "oauth", "set", server_text.as_str()],
            vec![
                "mcp",
                "oauth",
                "set",
                server_text.as_str(),
                "--client-id",
                "client",
                "--client-secret",
                "hunter2",
            ],
            vec!["mcp", "oauth", "set", server_text.as_str(), "client"],
        ] {
            assert!(
                Cli::try_parse_from(std::iter::once("neha").chain(line.iter().copied())).is_err(),
                "{line:?} must be refused"
            );
        }
    }

    #[test]
    fn mcp_oauth_set_help_names_the_secret_source() {
        let mut cli = Cli::command();
        let mcp = cli.find_subcommand_mut("mcp").expect("an mcp command");
        let oauth = mcp
            .find_subcommand_mut("oauth")
            .expect("an mcp oauth command");
        let set = oauth
            .find_subcommand_mut("set")
            .expect("an mcp oauth set command");
        let help = set
            .render_long_help()
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for stated in [
            "NEHA_MCP_OAUTH_SECRET",
            "never an argument",
            "An empty secret configures a public client",
            "any member may configure a personal override",
            "only the Admin configures the Space's shared app",
        ] {
            assert!(
                help.contains(stated),
                "`mcp oauth set --help` does not state {stated:?}:\n{help}"
            );
        }
    }

    #[test]
    fn an_empty_oauth_client_secret_configures_a_public_client() {
        assert!(oauth_client_secret(String::new()).is_none());

        let secret = oauth_client_secret("hunter2".to_owned()).expect("a non-empty secret is sent");
        let shown = format!("{secret:?}");
        assert_eq!(shown, "VaultSecret(..)");
        assert!(!shown.contains("hunter2"), "{shown}");

        // The call the CLI sends redacts the secret too: a log or a panic
        // message that formats it cannot carry the secret.
        let call = CommandCall::McpOAuthClientSet {
            server: Id::new(),
            scope: None,
            client_id: "client.example.com".to_owned(),
            client_secret: oauth_client_secret("hunter2".to_owned()),
            scopes: None,
            auth_method: Some(OAuthTokenAuthMethod::ClientSecretPost),
            send_resource: Some(false),
        };
        let shown = format!("{call:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
    }

    #[test]
    fn an_explicit_none_auth_method_ignores_a_stale_secret_without_a_terminal() {
        // The environment is read by a child test process: setting a variable
        // in this process would be unsafe under the crate's `unsafe_code`
        // forbid, and its stdin is closed so no terminal prompt can succeed.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "cli::mcp::tests::oauth_client_secret_environment_probe_child",
            ])
            .env("NEHA_TEST_OAUTH_SECRET_PROBE", "1")
            .env("NEHA_MCP_OAUTH_SECRET", "stale")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("the child test process starts");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "the secret environment probe failed: {stdout}"
        );
    }

    #[test]
    fn oauth_client_secret_environment_probe_child() {
        if std::env::var_os("NEHA_TEST_OAUTH_SECRET_PROBE").is_none() {
            return;
        }
        let server = Id::new().to_string();
        let Top::Mcp {
            command:
                McpCommand::OAuth {
                    command: OAuthCommand::Set { auth_method, .. },
                },
        } = parse(&[
            "mcp",
            "oauth",
            "set",
            server.as_str(),
            "--client-id",
            "cid",
            "--auth-method",
            "none",
        ])
        else {
            panic!("`mcp oauth set --auth-method none` parses");
        };
        assert_eq!(auth_method, Some(OAuthClientAuthMethod::None));
        let secret = oauth_client_secret_for(auth_method, mcp_oauth_client_secret)
            .expect("an explicit none method needs no secret");
        assert!(secret.is_none(), "a public client receives no secret");

        // A secret-requiring method still reads the same environment value.
        let secret = oauth_client_secret_for(
            Some(OAuthClientAuthMethod::ClientSecretBasic),
            mcp_oauth_client_secret,
        )
        .expect("a confidential method reads the environment secret");
        assert!(secret.is_some(), "a confidential method sends its secret");
    }

    #[test]
    fn an_omitted_or_confidential_auth_method_still_reads_the_secret() {
        for method in [
            None,
            Some(OAuthClientAuthMethod::ClientSecretBasic),
            Some(OAuthClientAuthMethod::ClientSecretPost),
        ] {
            let mut read = false;
            let secret = oauth_client_secret_for(method, || {
                read = true;
                Ok(oauth_client_secret("hunter2".to_owned()))
            })
            .unwrap();
            assert!(read, "{method:?} reads the client secret");
            assert!(secret.is_some(), "{method:?} sends the secret");
        }
    }

    #[test]
    fn a_loopback_sign_in_refusal_for_a_client_metadata_document_names_the_loopback_limit() {
        let refusal = anyhow::Error::new(crate::client::SpaceRefusal {
            code: "invalid_argument".to_owned(),
            message: CLIENT_METADATA_ORIGIN_REQUIRED.to_owned(),
        });
        let error = loopback_sign_in_error(refusal);
        let refusal = error
            .downcast_ref::<crate::client::SpaceRefusal>()
            .expect("the refusal keeps its Space refusal class");
        assert_eq!(refusal.code, "invalid_argument");
        assert_eq!(refusal.message, CLIENT_METADATA_LOOPBACK_ERROR);
        assert!(refusal.message.contains("loopback"), "{}", refusal.message);
        assert!(
            refusal.message.contains("neha mcp oauth set"),
            "{}",
            refusal.message
        );
        assert!(
            !refusal
                .message
                .contains("needs a public HTTPS Space origin"),
            "a terminal flow does not report the browser-only origin requirement: {}",
            refusal.message
        );

        // Any other refusal is the Space's own answer and passes through.
        for message in [
            "the authorization server does not support dynamic registration or a client metadata \
             document",
            "the MCP server's authorization metadata could not be read",
        ] {
            let error = loopback_sign_in_error(anyhow::Error::new(crate::client::SpaceRefusal {
                code: "invalid_argument".to_owned(),
                message: message.to_owned(),
            }));
            assert_eq!(
                error
                    .downcast_ref::<crate::client::SpaceRefusal>()
                    .unwrap()
                    .message,
                message
            );
        }

        // A failure that is not a Space refusal passes through unchanged.
        let error = loopback_sign_in_error(anyhow::anyhow!("the browser sign-in did not finish"));
        assert_eq!(error.to_string(), "the browser sign-in did not finish");
    }

    #[test]
    fn an_oauth_client_set_prints_the_public_half() {
        let server = Id::new();
        let result = McpOAuthClientResult {
            server,
            client_id: Some("client.example.com".to_owned()),
            has_secret: true,
            auth_method: Some(OAuthTokenAuthMethod::ClientSecretBasic),
            send_resource: Some(true),
            scopes: Some("mail.readonly".to_owned()),
            source: Some(McpOAuthClientSource::Space),
            client_scope: McpScope::Space,
            cleared: false,
            user: Id::new(),
        };
        assert_eq!(
            mcp_oauth_set_lines(&result),
            vec![
                format!("Configured the OAuth client for MCP server {server}."),
                "  client_id: client.example.com".to_owned(),
                "  has_secret: true".to_owned(),
                "  auth_method: client_secret_basic".to_owned(),
                "  send_resource: true".to_owned(),
                "  scopes: mail.readonly".to_owned(),
                "  source: space".to_owned(),
            ]
        );

        // A client the Admin left to discovery's scopes says so instead of
        // printing nothing.
        let result = McpOAuthClientResult {
            client_id: Some("client.example.com".to_owned()),
            has_secret: false,
            auth_method: Some(OAuthTokenAuthMethod::None),
            scopes: None,
            ..result
        };
        assert_eq!(
            mcp_oauth_set_lines(&result),
            vec![
                format!("Configured the OAuth client for MCP server {server}."),
                "  client_id: client.example.com".to_owned(),
                "  has_secret: false".to_owned(),
                "  auth_method: none".to_owned(),
                "  send_resource: true".to_owned(),
                "  scopes: discovery default".to_owned(),
                "  source: space".to_owned(),
            ]
        );
    }

    #[test]
    fn an_oauth_client_clear_reports_the_server() {
        let server = Id::new();
        let result = McpOAuthClientResult {
            server,
            client_id: None,
            has_secret: false,
            auth_method: None,
            send_resource: None,
            scopes: None,
            source: None,
            client_scope: McpScope::Space,
            cleared: true,
            user: Id::new(),
        };
        assert_eq!(
            mcp_oauth_clear_lines(&result),
            vec![format!("Cleared the OAuth client for MCP server {server}.")]
        );
    }

    #[test]
    fn an_oauth_client_info_shows_the_redirect_uri_and_a_missing_client() {
        let info = oauth_info(None);
        let server = info.server;
        assert_eq!(
            mcp_oauth_show_lines(&info),
            vec![
                format!("OAuth client for MCP server {server}."),
                "  url: https://mcp.example.com/mcp".to_owned(),
                "  issuer: https://auth.example.com".to_owned(),
                "  redirect_uri: https://neha.example.com/api/mcp/signin/key/callback".to_owned(),
                "  registration_supported: false".to_owned(),
                "  client_id_metadata_document_supported: false".to_owned(),
                "  sign_in_ready: false".to_owned(),
                "  reason: client_required".to_owned(),
                "  oauth_client: none".to_owned(),
            ]
        );
    }

    #[test]
    fn an_oauth_client_info_shows_the_configured_client_and_escapes_its_text() {
        let mut info = oauth_info(Some(oauth_client(
            "client.example.com",
            true,
            Some("mail.readonly"),
            McpOAuthClientSource::Deployment,
        )));
        info.url = "https://mcp.example.com/mcp\n".to_owned();
        info.issuer = "https://auth.example.com\u{001b}[2J".to_owned();
        info.registration_supported = true;
        info.client_id_metadata_document_supported = true;
        let server = info.server;
        let lines = mcp_oauth_show_lines(&info);
        assert_eq!(
            lines,
            vec![
                format!("OAuth client for MCP server {server}."),
                "  url: https://mcp.example.com/mcp\\n".to_owned(),
                "  issuer: https://auth.example.com\\u{001b}[2J".to_owned(),
                "  redirect_uri: https://neha.example.com/api/mcp/signin/key/callback".to_owned(),
                "  registration_supported: true".to_owned(),
                "  client_id_metadata_document_supported: true".to_owned(),
                "  sign_in_ready: true".to_owned(),
                "  oauth_client: deployment".to_owned(),
                "    client_id: client.example.com".to_owned(),
                "    has_secret: true".to_owned(),
                "    auth_method: client_secret_basic".to_owned(),
                "    send_resource: true".to_owned(),
                "    scopes: mail.readonly".to_owned(),
            ]
        );
        assert!(
            lines.iter().all(|line| !line.chars().any(char::is_control)),
            "no raw control character reaches the terminal: {lines:?}"
        );
    }
}
