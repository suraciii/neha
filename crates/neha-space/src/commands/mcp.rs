//! The MCP commands: connecting servers, attaching credentials, listing them,
//! and letting a Bot call their tools.
//!
//! A server belongs to the Space or to the User who connected it, and its
//! credential lives in the Vault rather than in the record. The stdio launch
//! specification lives here too, so discovery, a listing, and a call resolve a
//! package's roots by one rule.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, McpTransport};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use crate::local::LocalPluginRoot;
use crate::mcp::{
    McpCredentialError, ResolvedMcpCredential, refresh_after_rejection, resolve_mcp_bearer,
};
use crate::plugins::{PackageExtraction, materialize_package, package_executable_paths};
use crate::secrets::Secrets;
use neha_blob::blobs::Blobs;
use neha_record::state::{McpOAuthClientSource, McpOAuthClientView, McpServerView};

use super::{
    CommandContext, Outcome, append, append_with_secrets, recorded_outcome, replay_owned,
    store_error,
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
        crate::mcp::McpError::Protocol(_) => "failed",
    }
    .to_owned()
}

/// The budget one stdio call gets for starting its server, shaking hands, and
/// calling the tool.
///
/// An HTTP call spends its budget on one request; a stdio call spends the same
/// budget on one use of a freshly started client.
pub(crate) const STDIO_CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// The one deadline a stdio action's call and app read share.
///
/// A stdio action starts a server, shakes hands, calls the tool, and then may
/// read the tool's app from the same client. One action gets one budget: the
/// deadline is computed once, before the start, and the app read gets only what
/// the call left of it. An HTTP action keeps its own client's budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StdioDeadline(tokio::time::Instant);

impl StdioDeadline {
    /// The deadline an action started now gets.
    pub(crate) fn after(budget: Duration) -> Self {
        Self(tokio::time::Instant::now() + budget)
    }

    /// Runs one phase of an action within what is left of its budget.
    pub(crate) async fn run<F: std::future::Future>(
        self,
        phase: F,
    ) -> Result<F::Output, tokio::time::error::Elapsed> {
        tokio::time::timeout_at(self.0, phase).await
    }
}

/// The recorded launch configuration and the Package that owns it.
struct StdioLocations {
    recorded: neha::record::StdioServer,
    name: String,
    digest: String,
}

/// Finds the installed Package that owns one projected stdio server.
fn stdio_locations(
    state: neha_record::state::StateRef<'_>,
    server: &McpServerView,
) -> Result<StdioLocations, String> {
    let recorded = server
        .stdio()
        .ok_or_else(|| "the MCP server is not a stdio server".to_owned())?;
    let plugin = server
        .plugin
        .ok_or_else(|| "the MCP server does not belong to an installed package".to_owned())?;
    let (name, digest) = {
        let state = state
            .read()
            .map_err(|_| "the Space state is locked".to_owned())?;
        let view = state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .ok_or_else(|| "the MCP server's package is no longer installed".to_owned())?;
        (view.name.clone(), view.digest.clone())
    };

    Ok(StdioLocations {
        recorded,
        name,
        digest,
    })
}

/// Reads one installed Package and extracts the copy one launch will use.
///
/// The archive stays in the File store. The temporary root and its ownership
/// guard travel with the specification into the stdio client, which drops the
/// process before the copy.
async fn installed_stdio_package(
    state: neha_record::state::StateRef<'_>,
    blobs: &Blobs,
    allow_stdio: bool,
    server: &McpServerView,
) -> Result<(StdioLocations, PathBuf, Arc<PackageExtraction>), String> {
    if !allow_stdio {
        return Err(crate::mcp::STDIO_REFUSAL.to_owned());
    }
    let locations = stdio_locations(state, server)?;
    let files = super::plugins::read_installed_archive(blobs, &locations.digest)
        .await
        .map_err(|error| error.to_string())?;
    let package = crate::plugins::validate(&files)
        .map_err(|_| "the installed copy of the package cannot be prepared".to_owned())?;
    if package.manifest.name != locations.name {
        return Err("the installed copy of the package names another package".to_owned());
    }
    let (root, guard) = materialize_package(&files, &package_executable_paths(&package.servers))
        .map_err(|_| "the installed copy of the package cannot be prepared".to_owned())?;

    Ok((locations, root, guard))
}

/// Where one recorded stdio server starts.
///
/// The record keeps the working directory symbolic: a `/`-separated path
/// relative to the one root its `data_cwd` bit names, with any further
/// `${PLUGIN_ROOT}` or `${PLUGIN_DATA}` text left as the package wrote it and
/// with the `..` components its meaning needs. This expands the two recognized
/// placeholders once against the Space's own roots, normalizes the expanded
/// path, and requires it to stay in that root. The expression is resolved only
/// here, against the real roots: what a `..` removes is not known while the
/// record is read.
///
/// The install runs this before registering a package's stdio server, with the
/// root shape a launch will use, and skips a server whose directory leaves it: the
/// loader kept the expression because it could not know those roots. The launch
/// runs it again for the server it is about to start. A missing data-rooted
/// directory is the first launch's to create safely; the launch refuses a
/// missing package-rooted one, because the launch extraction did not create it.
///
/// # Errors
///
/// Returns the launch's fixed reason when the expansion leaves the root the
/// record names.
pub(super) fn recorded_working_directory(
    recorded: &neha::record::StdioServer,
    plugin_root: &Path,
    plugin_data: &Path,
) -> Result<PathBuf, String> {
    let root = if recorded.data_cwd {
        plugin_data
    } else {
        plugin_root
    };
    crate::stdio::resolve_launch_cwd(
        root,
        recorded.cwd.as_deref().unwrap_or_default(),
        plugin_root,
        plugin_data,
    )
    .map_err(|error| error.to_string())
}

/// The credential a call by `acting` would find for one server.
///
/// The acting User's personal credential wins over the Space's. A static token
/// passes through unchanged, and an OAuth credential is refreshed first when
/// it reached its refresh window. Only a successfully read `None` means no
/// credential: a Vault read that fails is not an absent one, so it is refused
/// rather than calling as another account.
pub(crate) async fn selected_mcp_credential(
    secrets: &Secrets,
    oauth: &crate::oauth::OAuthClient,
    deployment: &[crate::config::OAuthClientConfig],
    security: crate::config::SecurityPolicy,
    server: Id,
    acting: Id,
) -> Result<ResolvedMcpCredential, McpCredentialError> {
    resolve_mcp_bearer(secrets, oauth, server, acting, security, deployment).await
}

/// The bearer a stdio server receives as `NEHA_MCP_TOKEN`.
///
/// A stdio launch does not run an authorization flow, so it sends the stored
/// token as it is. An OAuth envelope still contributes its access token, and a
/// corrupt slot is refused before the process starts.
async fn selected_stdio_credential(
    secrets: &Secrets,
    server: Id,
    acting: Id,
) -> Result<Option<String>, String> {
    let stored = match secrets.stored_mcp_credential(server, Some(acting)).await {
        Ok(Some(stored)) => Some(stored),
        Ok(None) => secrets
            .stored_mcp_credential(server, None)
            .await
            .map_err(|_| "the MCP server's credential cannot be read")?,
        Err(_) => return Err("the MCP server's credential cannot be read".to_owned()),
    };
    Ok(stored.map(|stored| stored.bearer().to_owned()))
}

/// Resolves one stdio server's launch specification against the local package root.
///
/// The record keeps the package's symbolic form: the command is resolved
/// against the temporary directory extracted for this launch, and the two
/// roots replace the placeholders in the arguments and the environment.
/// Nothing is cached: a discovery and a call each resolve from the stored
/// archive, the record, and the Vault as they are now. The specification is one
/// use of one client.
///
/// The credential is the one a call would find: the acting User's personal one
/// wins over the Space's. A credential that cannot be read is not an absent
/// one, so the specification is refused instead of launching as another
/// account. A machine whose sandbox cannot start a process refuses the launch
/// here too, before it reaches a client.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stdio_spec(
    state: neha_record::state::StateRef<'_>,
    local_plugins: Option<&LocalPluginRoot>,
    blobs: &Blobs,
    allow_stdio: bool,
    secrets: &Secrets,
    _bot: Id,
    acting: Id,
    server: &McpServerView,
) -> Result<crate::stdio::StdioSpec, String> {
    let credential = selected_stdio_credential(secrets, server.server, acting).await?;
    stdio_spec_with_credential(state, local_plugins, blobs, allow_stdio, credential, server).await
}

/// Resolves one stdio server's launch with the credential the caller already
/// selected.
///
/// A relayed request reads the caller's credential once and uses that same one
/// for the discovery, the launch, and the redaction of the answer: a Vault
/// write between those steps cannot make the server receive one token while
/// the response is scrubbed with another.
#[allow(clippy::too_many_arguments)]
pub(super) async fn stdio_spec_with_credential(
    state: neha_record::state::StateRef<'_>,
    local_plugins: Option<&LocalPluginRoot>,
    blobs: &Blobs,
    allow_stdio: bool,
    credential: Option<String>,
    server: &McpServerView,
) -> Result<crate::stdio::StdioSpec, String> {
    let local_plugins = local_plugins.ok_or_else(|| crate::mcp::STDIO_REFUSAL.to_owned())?;
    let (locations, plugin_root, guard) =
        installed_stdio_package(state, blobs, allow_stdio, server).await?;
    let plugin_data = local_plugins.plugin_data_dir(&locations.name);
    let StdioLocations { recorded, .. } = locations;
    let command = crate::stdio::resolve_command(&recorded.command, &plugin_root)
        .map_err(|error| error.to_string())?;
    // A launch is refused before it starts anything when this machine's sandbox
    // cannot start a process: the fixed reason names the sandbox, never the
    // package or a credential.
    if !crate::stdio::sandbox_smoke() {
        return Err(crate::stdio::sandbox_unavailable_reason().to_owned());
    }
    let args = recorded
        .args
        .iter()
        .map(|argument| crate::stdio::expand_placeholders(argument, &plugin_root, &plugin_data))
        .collect();
    let env = recorded
        .env
        .iter()
        .map(|(name, value)| {
            (
                name.clone(),
                crate::stdio::expand_placeholders(value, &plugin_root, &plugin_data),
            )
        })
        .collect();
    // The working directory hangs from one of the two roots the sandbox
    // mounts. A data-rooted directory is the package's own, and a first launch
    // may name one that does not exist yet: the launcher creates it safely,
    // one component at a time, when it starts the server. The package root is
    // extracted for this launch and must already be there.
    let cwd = recorded_working_directory(&recorded, &plugin_root, &plugin_data)?;

    Ok(crate::stdio::StdioSpec {
        command,
        args,
        env,
        cwd,
        plugin_root,
        plugin_data,
        space_home: local_plugins.space_home().to_path_buf(),
        private_roots: local_plugins.private_roots().to_vec(),
        credential,
        package_guard: Some(guard),
    })
}

/// Whether one stdio server could be launched, without starting its process.
///
/// The answer comes from the launch's own checks before it runs anything: the
/// package directory is there, the recorded command is one this machine may
/// execute, the sandbox can start a process, and the launch configuration is
/// runnable. The checks are the launch's, minus creation: a data-rooted working
/// directory may not exist yet (the first launch creates it safely), so a
/// listing checks the components that are already there and writes nothing. A
/// component that exists but is not a directory inside the data root leaves the
/// row unconnected with the launch's fixed reason.
async fn stdio_launchable(
    context: &CommandContext<'_>,
    server: &McpServerView,
) -> Result<(), String> {
    let local_plugins = context
        .local_plugins
        .ok_or_else(|| crate::mcp::STDIO_REFUSAL.to_owned())?;
    let (locations, plugin_root, guard) = installed_stdio_package(
        context.state,
        context.blobs,
        context.config.policy.security.allow_stdio_mcp,
        server,
    )
    .await?;
    let plugin_data = local_plugins.plugin_data_dir(&locations.name);
    let StdioLocations { recorded, .. } = locations;
    let command = crate::stdio::resolve_command(&recorded.command, &plugin_root)
        .map_err(|error| error.to_string())?;
    if !crate::stdio::sandbox_smoke() {
        return Err(crate::stdio::sandbox_unavailable_reason().to_owned());
    }
    let probe = crate::stdio::StdioSpec {
        command,
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: recorded_working_directory(&recorded, &plugin_root, &plugin_data)?,
        plugin_root,
        plugin_data,
        space_home: local_plugins.space_home().to_path_buf(),
        private_roots: local_plugins.private_roots().to_vec(),
        credential: None,
        package_guard: Some(guard),
    };
    crate::stdio::check_launch(&probe).map_err(|error| error.to_string())
}

/// Whether the Space could reach one projected server with one credential.
///
/// A stdio server is never started to answer this: its launch is checked, and
/// a call starts it. An HTTP server is asked over the network, as before.
async fn mcp_view_reachable(
    context: &CommandContext<'_>,
    server: &McpServerView,
    credential: &str,
) -> bool {
    match server.transport() {
        McpTransport::StreamableHttp => match server.url.as_deref() {
            Some(url) => mcp_reachable(
                url,
                Some(credential),
                &server.headers,
                context.config.policy.security.clone(),
                true,
            )
            .await
            .is_ok(),
            None => false,
        },
        McpTransport::Stdio => stdio_launchable(context, server).await.is_ok(),
    }
}

/// Disconnects an MCP server its account added and deletes its stored
/// credentials in the same transaction.
pub(super) async fn mcp_remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    server: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // A removal changes what the Space holds, so it takes the same lock a
    // library change takes: its read and its append are one decision.
    let _library = context.locks.library().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // A removal deletes approval rules naming the server in the same append, so
    // serialize with rule changes using the same `library` -> `approvals` order
    // as package and Bot deletion.
    let _decisions = context.locks.approvals().await;
    let view = {
        let state = context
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
        .delete_mcp_server_write(server)
        .map_err(|_| ApiError::internal("cannot remove the MCP credential"))?;
    // Rules that name the removed server, or one of its tools, can never match
    // again: remove them in the same append. A plugin-owned server was refused
    // above, so this is a legacy direct server.
    let rule_drafts = {
        let state = context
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
    let result = json!({
        "server": server,
        "name": view.name,
        // The command's owner: a recorded answer is replayed only to them.
        "user": account.id,
    });
    let appended = append_with_secrets(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        vec![secret_write],
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    context.mcp_tools.invalidate();

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Lets a Bot call an MCP server's tools, or stops it.
pub(super) async fn bot_mcp(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    server: Id,
    enabled: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // Changing which servers a Bot may call is a registry change: its read and
    // its append are one decision under the same lock a library change takes.
    let _library = context.locks.library().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let (server_view, unchanged) = {
        let state = context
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
        let result = json!({"bot": bot, "server": server, "name": server_view.name});
        context
            .store
            .record_command_result(command_id, &fingerprint, result.clone())
            .await
            .map_err(store_error)?;
        if let Some(outcome) =
            replay_owned(context.store, command_id, &fingerprint, account).await?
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
    let result = json!({"bot": bot, "server": server, "name": server_view.name});
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Connects an MCP server for the Space or one User.
pub(super) async fn mcp_add(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: neha::surface::McpAdd,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // One Deployment snapshot per command: the custom-URL policy below applies
    // to every remote URL add, whichever account or scope asks.
    let deployment = context.deployment_plugins().await?;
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
    // An empty address names no HTTP endpoint: it names the existing stdio
    // server of that name, whose credential belongs to the Space. `mcp add`
    // still registers HTTP servers, and every other empty address is refused
    // before anything is read or written.
    if arguments.url.trim().is_empty() {
        // A stdio attach changes the Vault and the record, so it takes the
        // library lock and rechecks a retry that finished while it waited.
        let _library = context.locks.library().await;
        if let Some(outcome) =
            replay_owned(context.store, command_id, &fingerprint, account).await?
        {
            return Ok(outcome);
        }
        return mcp_attach_space_credential(
            context,
            account,
            command_id,
            fingerprint,
            &name,
            arguments,
        )
        .await;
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
        if !deployment.plugins.allow_custom_mcp_urls {
            let known = {
                let state = context
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                state.mcp_named(&name).is_some_and(|server| {
                    server.url.as_deref() == Some(url.as_str())
                        && (server.scope == neha::record::McpScope::Space
                            || server.user == Some(account.id))
                })
            };
            if !known {
                return Err(ApiError::forbidden(
                    "this Deployment does not allow probing a custom MCP URL",
                ));
            }
        }
        let connection = mcp_reachable(
            &url,
            arguments.credential.as_deref(),
            &std::collections::BTreeMap::new(),
            context.config.policy.security.clone(),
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
        let mut result = json!({"connected": connected});
        if oauth {
            result["oauth"] = json!(true);
        }
        if let Err(error) = connection {
            result["reason"] = json!(mcp_http_failure_reason(error));
        }
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    // A registration changes what the Space holds, so the write path takes the
    // same lock a library change takes. A retry may have finished while this
    // command waited, so ask again under the lock. The read-only probe above
    // never takes it and cannot block a library write while it waits on HTTP.
    let _library = context.locks.library().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let existing = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.mcp_named(&name).cloned()
    };
    // A custom external URL is an Operator policy: when the Deployment turns
    // custom URLs off, no account registers one through this direct path,
    // whether for the Space or personally. Attaching a credential to a server
    // the Space already holds under this exact name and address is not adding
    // a URL and stays available; the stdio attach above is untouched. Only a
    // Space server is exempt here: a personal server is not something this
    // write path may reuse or reveal, even for its owner.
    if !deployment.plugins.allow_custom_mcp_urls
        && !existing.as_ref().is_some_and(|server| {
            server.scope == neha::record::McpScope::Space
                && server.url.as_deref() == Some(url.as_str())
        })
    {
        return Err(ApiError::forbidden(
            "this Deployment does not allow adding a custom MCP URL",
        ));
    }
    // A User who adds an existing Space server with their own credential
    // connects it for themselves; the Admin adding it for the Space attaches
    // the Space's. It is one server, not a second one, either way.
    if let Some(existing) = existing {
        if existing.scope != neha::record::McpScope::Space {
            return Err(ApiError::invalid_argument(
                "the Space already holds an MCP server under this name",
            ));
        }
        if existing.url.as_deref() != Some(url.as_str()) {
            return Err(ApiError::invalid_argument(
                "connecting an existing server keeps the address the Space connected",
            ));
        }
        // Where the credential touches the record: the Admin adds the Space's,
        // every account adds its own.
        let user = match arguments.scope {
            neha::record::McpScope::User => Some(account.id),
            neha::record::McpScope::Space if account.is_admin => None,
            neha::record::McpScope::Space => {
                return Err(ApiError::forbidden(
                    "only the Admin connects an MCP server for the Space",
                ));
            }
        };
        let Some(credential) = arguments.credential else {
            return Err(ApiError::invalid_argument(match user {
                Some(_) => "connecting a server with your own credential needs one",
                None => "connecting a server for the Space needs its credential",
            }));
        };
        if !neha::record::McpServerAdded::valid_credential(&credential) {
            return Err(ApiError::invalid_argument(
                "an MCP credential holds only the characters a bearer token takes",
            ));
        }
        let secret_writes = context
            .secrets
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
                // server: a User's own credential stays between the User and
                // the Space, even on a Space server. A Space credential's
                // change is the Space's and carries the server's scope.
                "scope": if user.is_some() {
                    neha::record::McpScope::User
                } else {
                    existing.scope
                },
            }),
        );
        let result = json!({
            "server": existing.server,
            "name": existing.name,
            "url": existing.url,
            // The server stays the Space's, whatever credential this attached.
            "scope": "space",
            // The command's owner, not the server's: a recorded answer is
            // replayed only to the account whose command it was.
            "user": account.id,
            "by": existing.by,
            "connected": connected,
        });
        let appended = append_with_secrets(
            context.store,
            command_id,
            fingerprint,
            vec![draft],
            Some(result.clone()),
            secret_writes,
        )
        .await?;
        if appended.existing {
            return recorded_outcome(context.store, command_id).await;
        }

        context.mcp_tools.invalidate();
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
    let user = match arguments.scope {
        neha::record::McpScope::Space => None,
        neha::record::McpScope::User => Some(account.id),
    };
    let secret_writes = match &arguments.credential {
        Some(credential) => context
            .secrets
            .seal_static_mcp_credential_writes(server, user, credential)
            .map_err(|_| ApiError::internal("cannot store the MCP credential"))?,
        None => Vec::new(),
    };
    let connection = mcp_reachable(
        &url,
        arguments.credential.as_deref(),
        &std::collections::BTreeMap::new(),
        context.config.policy.security.clone(),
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
            "user": user,
            "by": account.id,
        }),
    );
    let mut result = json!({
        "server": server,
        "name": name,
        "url": url,
        // Whose server it is, by scope: a Space server belongs to no User.
        "scope": match arguments.scope {
            neha::record::McpScope::Space => "space",
            neha::record::McpScope::User => "user",
        },
        // The command's owner, not the server's: a recorded answer is replayed
        // only to the account whose command it was. For a User's own server
        // the two are the same account, and `scope` names the owner.
        "user": account.id,
        "by": account.id,
        "connected": connected,
    });
    if let Some(reason) = reason {
        result["reason"] = json!(reason);
    }
    let appended = append_with_secrets(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        secret_writes,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    context.mcp_tools.invalidate();
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// The fixed answer an `mcp add` without an address gives when it names no
/// existing package stdio server.
const EMPTY_MCP_ADDRESS: &str = concat!(
    "an MCP server's address is required unless the name is an installed ",
    "package's stdio server"
);

/// Attaches the Space's credential to a package's existing stdio server.
///
/// `mcp add` without an address reaches this instead of registering a server: a
/// stdio server is one only a package brings, so the name must be one the
/// Space already holds as a stdio server, and the credential is the Space's,
/// which only the Admin may attach. It appends the update event an HTTP Space
/// attach appends, so the projection and the event stream see one shape, and a
/// retry replays the recorded answer instead of attaching twice.
async fn mcp_attach_space_credential(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    name: &str,
    arguments: neha::surface::McpAdd,
) -> Result<Outcome, ApiError> {
    if !context.config.policy.security.allow_stdio_mcp {
        return Err(ApiError::invalid_argument(
            "this deployment does not allow stdio MCP servers",
        ));
    }
    if !account.is_admin {
        return Err(ApiError::forbidden(
            "only the Admin attaches the Space's credential to a package's stdio server",
        ));
    }
    if arguments.scope != neha::record::McpScope::Space {
        return Err(ApiError::invalid_argument(EMPTY_MCP_ADDRESS));
    }
    let existing = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.mcp_named(name).cloned()
    };
    // The address stays required for every other server: a name the Space does
    // not hold, or an HTTP server under it, is not a stdio server to attach to.
    let Some(existing) = existing.filter(|server| server.transport() == McpTransport::Stdio) else {
        return Err(ApiError::invalid_argument(EMPTY_MCP_ADDRESS));
    };
    // An empty token attaches nothing: a launch must either carry the Space's
    // credential or none.
    let Some(credential) = arguments
        .credential
        .filter(|credential| !credential.trim().is_empty())
    else {
        return Err(ApiError::invalid_argument(
            "attaching the Space's credential to a stdio server needs one",
        ));
    };
    // The same rule every registration applies: a token holds only what a
    // bearer token takes.
    if !neha::record::McpServerAdded::valid_credential(&credential) {
        return Err(ApiError::invalid_argument(
            "an MCP credential holds only the characters a bearer token takes",
        ));
    }
    // The Space's slot: a package's server belongs to the Space, and this
    // command writes only the credential the Admin gives it.
    let user = None;
    let secret_writes = context
        .secrets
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
            // A Space credential's change is the Space's: the event carries the
            // server's own scope, as an HTTP Space attach does.
            "scope": existing.scope,
        }),
    );
    let result = json!({
        "server": existing.server,
        "name": existing.name,
        "url": existing.url,
        "scope": "space",
        // The command's owner, not the server's: a recorded answer is replayed
        // only to the account whose command it was.
        "user": account.id,
        "by": existing.by,
        "connected": connected,
    });
    let appended = append_with_secrets(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        secret_writes,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    context.mcp_tools.invalidate();
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Which credential slots a call by `reader` would find for one server.
///
/// The personal slot wins over the Space's, the order a call takes. The kind
/// names both slots whatever the server's scope: a list row shows what the
/// Vault holds, not what the scope promises.
async fn mcp_reader_credential_kind(
    secrets: &Secrets,
    server: Id,
    reader: Id,
) -> Result<&'static str, ApiError> {
    let personal = secrets
        .has_mcp_credential(server, Some(reader))
        .await
        .map_err(|_| ApiError::internal("cannot read the MCP credential"))?;
    let space = secrets
        .has_mcp_credential(server, None)
        .await
        .map_err(|_| ApiError::internal("cannot read the MCP credential"))?;
    let kind = match (personal, space) {
        (true, true) => "space-and-user",
        (true, false) => "user",
        (false, true) => "space",
        (false, false) => "none",
    };

    Ok(kind)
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
    context: &CommandContext<'_>,
    server: &McpServerView,
    reader: Id,
    deployment: &[crate::config::OAuthClientConfig],
) -> Result<(Option<String>, &'static str, bool, Option<String>), ApiError> {
    let kind = mcp_reader_credential_kind(context.secrets, server.server, reader).await?;
    let restricted = matches!(
        (server.scope, server.user),
        (neha::record::McpScope::User, Some(user)) if user != reader
    );
    let resolved = if restricted {
        ResolvedMcpCredential::anonymous()
    } else {
        match selected_mcp_credential(
            context.secrets,
            context.oauth,
            deployment,
            context.config.policy.security.clone(),
            server.server,
            reader,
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
        && crate::mcp::anonymous_requires_sign_in(server, deployment)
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
                    context.config.policy.security.clone(),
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
                            context.secrets,
                            context.oauth,
                            server.server,
                            reader,
                            context.config.policy.security.clone(),
                            deployment,
                            &resolved,
                        )
                        .await
                        {
                            Ok(refreshed) => mcp_reachable(
                                url,
                                refreshed.token(),
                                &server.headers,
                                context.config.policy.security.clone(),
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
        // A stdio server needs no credential to run: the process decides
        // whether it wants one, and the Vault's is passed when it holds one.
        McpTransport::Stdio => stdio_launchable(context, server).await,
    };
    let reason = connection.as_ref().err().cloned();
    let found = resolved.token().map(str::to_owned);

    Ok((found, kind, connection.is_ok(), reason))
}

/// Whether a call by `reader` would reach one server the Space holds.
pub(super) async fn mcp_reader_reachable(
    context: &CommandContext<'_>,
    server: Id,
    reader: Id,
) -> Result<bool, ApiError> {
    let view = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.mcp(server).cloned()
    };
    let Some(view) = view else {
        return Ok(false);
    };

    let deployment = context.deployment_plugins().await?;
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
    context: &CommandContext<'_>,
    url: &str,
    headers: &std::collections::BTreeMap<String, String>,
) -> bool {
    context.oauth.advertises_authorization(url, headers).await
}

/// One MCP server as a reader sees it.
#[cfg(test)]
pub(super) async fn mcp_view(
    context: &CommandContext<'_>,
    server: McpServerView,
    reader: Id,
) -> Result<Value, ApiError> {
    let deployment = context.deployment_plugins().await?;
    mcp_view_with(context, server, reader, &deployment.oauth_clients).await
}

/// [`mcp_view`] against one Deployment snapshot.
async fn mcp_view_with(
    context: &CommandContext<'_>,
    server: McpServerView,
    reader: Id,
    deployment: &[crate::config::OAuthClientConfig],
) -> Result<Value, ApiError> {
    let (_found, kind, connected, reason) =
        mcp_reader_connection_with(context, &server, reader, deployment).await?;
    let by_name = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .users
        .get(&server.by)
        .map(|user| user.display_name.clone())
        .unwrap_or_default();

    let oauth_client = effective_oauth_client(&server, deployment);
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
        "plugin": server.plugin,
        "oauth_client": oauth_client,
        "credential": kind,
        "connected": connected,
    });
    // An unconnected row answers why, so a client can show the reason instead
    // of only an unconnected server. The field is additive: a connected row
    // carries nothing new.
    if let Some(reason) = reason {
        row["reason"] = json!(reason);
    }

    Ok(row)
}

/// The OAuth client a sign-in would use for one server, without its secret.
///
/// A Space's own client wins over the Deployment's, the order
/// [`crate::mcp::oauth::OAuthClient`] resolves a sign-in in. The returned view
/// carries public metadata only: `has_secret` says whether the Vault or the
/// configuration holds one.
#[must_use]
pub(crate) fn effective_oauth_client(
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
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    server: Id,
    credential: Option<String>,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // A connection changes what the Space holds, so it takes the same lock a
    // library change takes: the checks below and the append are one decision.
    // A retry of this same command may have finished while this one waited, so
    // ask again under the lock.
    let _library = context.locks.library().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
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
    let user = Some(account.id);
    let secret_writes = context
        .secrets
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
    let result = json!({
        "server": server,
        // The credential this attached is the caller's, whatever the server's
        // scope: a Space server keeps its own credential untouched.
        "credential": "user",
        "connected": connected,
        // The command's owner, not the server's: a recorded answer is replayed
        // only to the account whose command it was.
        "user": account.id,
    });
    let appended = append_with_secrets(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        secret_writes,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    context.mcp_tools.invalidate();
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Lists the MCP servers one account can see, with the reachability a call
/// would find.
pub(super) async fn mcp_list(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let servers: Vec<neha_record::state::McpServerView> = {
        let state = context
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
    let deployment = context.deployment_plugins().await?;
    let views = futures_util::future::join_all(
        servers
            .into_iter()
            .map(|server| mcp_view_with(context, server, account.id, &deployment.oauth_clients)),
    )
    .await;
    let servers = views.into_iter().collect::<Result<Vec<_>, ApiError>>()?;
    Ok(Outcome {
        committed: None,
        result: Value::Array(servers),
        queued: Vec::new(),
        events: Vec::new(),
    })
}
