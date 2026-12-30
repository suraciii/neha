//! Shared MCP credential selection, tool discovery, and the command surface's
//! MCP capabilities.
//!
//! A Run's tool offer and the command surface's MCP listing and app relay read
//! a server's declarations through this one module, so credential selection,
//! deadlines, declaration checks, and cache invalidation read the same
//! everywhere.

mod cache;

pub(crate) use self::cache::{CachedTool, McpToolsCache, cached_tool};

use neha::id::Id;
use neha::record::{EventDraft, McpTransport};
use serde_json::Value;

use crate::commands::runs::{bot_template, discover_tools, self_containers, skill_save};
use crate::config::OAuthClientConfig;
use crate::error::ApiError;
use crate::mcp::{McpCredentialError, ResolvedMcpCredential, resolve_mcp_bearer};
use crate::secrets::Secrets;
use neha_bot::run::OfferedTools;
use neha_record::state::McpServerView;
use neha_record_sql::store::SecretWrite;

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

/// The object-safe asynchronous MCP credential read used by discovery.
pub(crate) type McpCredentialFuture<'a> = std::pin::Pin<
    Box<
        dyn std::future::Future<
                Output = Result<crate::mcp::ResolvedMcpCredential, crate::mcp::McpCredentialError>,
            > + Send
            + 'a,
    >,
>;

/// The command-side MCP capabilities MCP discovery needs.
pub(crate) trait RunMcpCapabilities: Send + Sync {
    /// Returns the deployment's sign-in and egress policy.
    fn security(&self) -> crate::config::SecurityPolicy;

    /// Returns the OAuth client that refreshes and finishes sign-ins.
    fn oauth(&self) -> &crate::oauth::OAuthClient;

    /// Returns the Deployment Operator's preconfigured OAuth clients.
    fn deployment_oauth_clients(&self) -> &[crate::config::OAuthClientConfig];

    /// Returns the credential a call by the acting User would find.
    fn selected_mcp_credential<'a>(
        &'a self,
        secrets: &'a Secrets,
        server: Id,
        acting: Id,
    ) -> McpCredentialFuture<'a>;

    /// Returns the Space's process-local MCP tool cache, when available.
    fn mcp_tools_cache(&self) -> Option<&McpToolsCache> {
        None
    }
}

/// The command surface's MCP capabilities for one command or Run.
pub(crate) struct CommandMcp<'a> {
    pub(crate) security: crate::config::SecurityPolicy,
    /// The OAuth client that refreshes a sign-in's credential.
    pub(crate) oauth: &'a crate::oauth::OAuthClient,
    /// The Deployment Operator's preconfigured OAuth clients.
    pub(crate) deployment: &'a [crate::config::OAuthClientConfig],
    /// Process-local 30-second cache of successful MCP tool listings.
    pub(crate) mcp_tools: Option<&'a McpToolsCache>,
}

impl RunMcpCapabilities for CommandMcp<'_> {
    fn security(&self) -> crate::config::SecurityPolicy {
        self.security.clone()
    }

    fn oauth(&self) -> &crate::oauth::OAuthClient {
        self.oauth
    }

    fn deployment_oauth_clients(&self) -> &[crate::config::OAuthClientConfig] {
        self.deployment
    }

    fn selected_mcp_credential<'a>(
        &'a self,
        secrets: &'a Secrets,
        server: Id,
        acting: Id,
    ) -> McpCredentialFuture<'a> {
        Box::pin(selected_mcp_credential(
            secrets,
            self.oauth,
            self.deployment,
            self.security.clone(),
            server,
            acting,
        ))
    }

    fn mcp_tools_cache(&self) -> Option<&McpToolsCache> {
        self.mcp_tools
    }
}

/// The largest description and schema the Space accepts from one tool.
pub(crate) use neha_bot::run::journal::{MAX_MCP_DESCRIPTION_BYTES, MAX_MCP_SCHEMA_BYTES};

/// Whether a server's tool declaration fits what a Model call can carry.
///
/// One server's malformed declaration must not make every model request
/// invalid: the tool is left out, and the rest keeps working.
pub(crate) fn mcp_declaration_fits(tool: &crate::mcp::McpTool) -> bool {
    neha_bot::run::redaction::valid_mcp_tool_name(&tool.name)
        && tool.description.len() <= MAX_MCP_DESCRIPTION_BYTES
        && tool.input_schema.is_object()
        // A provider requires object-shaped function arguments; a schema of
        // another shape would make every request of the run invalid.
        && tool.input_schema.get("type").and_then(Value::as_str) == Some("object")
        && serde_json::to_vec(&tool.input_schema)
            .is_ok_and(|schema| schema.len() <= MAX_MCP_SCHEMA_BYTES)
}

/// Builds the compiled secret set covering one MCP server's credential,
/// address, and configured headers.
pub(crate) fn server_secret_set(
    credential: &crate::mcp::ResolvedMcpCredential,
    server: &neha_record::state::McpServerView,
) -> crate::vault::SecretSet {
    let mut builder = crate::vault::SecretSet::builder();
    crate::vault::add_connection(
        &mut builder,
        credential.token(),
        server.url.as_deref(),
        server.headers.values().map(String::as_str),
    );
    builder.extend_secrets(credential.redactions());
    builder.build()
}

/// Whether a tool declaration would carry a credential or connection secret
/// into a Model request or listing.
///
/// Checked across name, description, `ui://` URI, and decoded input schema in
/// plain, encoded, and base64 forms through [`crate::vault::SecretSet`].
pub(crate) fn declaration_carries(
    tool: &crate::mcp::McpTool,
    secrets: &crate::vault::SecretSet,
) -> bool {
    if secrets.is_empty() {
        return false;
    }
    secrets.contains_in_text(&tool.name)
        || secrets.contains_in_base64(&tool.name)
        || secrets.contains_in_text(&tool.description)
        || secrets.contains_in_base64(&tool.description)
        || tool
            .ui_resource
            .as_deref()
            .is_some_and(|uri| secrets.contains_in_text(uri) || secrets.contains_in_base64(uri))
        || secrets.contains_in_json(&tool.input_schema)
}

/// One successful server discovery and the credential it used.
#[derive(Debug)]
pub(crate) struct DiscoveredMcpTools {
    /// The tools the server made public to the Model.
    pub(crate) tools: std::sync::Arc<[crate::mcp::McpTool]>,
    /// Whether the server listed more tools than the client's per-server cap.
    pub(crate) truncated: bool,
    /// The acting User's credential, or the Space's when they have none.
    pub(crate) credential: crate::mcp::ResolvedMcpCredential,
}

/// The fixed class of one failed server discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum McpDiscoveryFailure {
    /// The server refused the credential.
    AuthRequired,
    /// The server could not be reached or did not answer in time.
    Unreachable,
    /// The launch configuration or the server's answer was unusable.
    Failed,
    /// The deployment refuses this transport with an actionable fixed reason.
    Refused(&'static str),
}

impl McpDiscoveryFailure {
    /// The fixed reason a client may read.
    pub(crate) const fn reason(self) -> &'static str {
        match self {
            Self::AuthRequired => "auth_required",
            Self::Unreachable => "unreachable",
            Self::Failed => "failed",
            Self::Refused(reason) => reason,
        }
    }
}

/// Maps one credential resolution failure to the closed discovery vocabulary.
fn credential_discovery_failure(error: crate::mcp::McpCredentialError) -> McpDiscoveryFailure {
    match error {
        crate::mcp::McpCredentialError::AuthRequired => McpDiscoveryFailure::AuthRequired,
        crate::mcp::McpCredentialError::Unreachable => McpDiscoveryFailure::Unreachable,
        crate::mcp::McpCredentialError::Failed | crate::mcp::McpCredentialError::Corrupt => {
            McpDiscoveryFailure::Failed
        }
    }
}

/// Opens one HTTP MCP server and lists its tools.
async fn http_tools(
    url: &str,
    credential: Option<&str>,
    headers: &std::collections::BTreeMap<String, String>,
    security: crate::config::SecurityPolicy,
) -> Result<(Vec<crate::mcp::McpTool>, bool), crate::mcp::McpError> {
    let mut client = crate::mcp::McpClient::new(url, credential, security)?.with_headers(headers);
    client.open().await?;
    client.tools_with_truncation().await
}

/// Whether one declaration is safe and valid for a run's Model request.
///
/// Both a Run's tool offer and the command that shows a server's tools use this
/// one rule, so a tool hidden from a Model never appears in the command either,
/// and neither the credential nor the server's address/headers can slip into a
/// Model prompt.
pub(crate) fn mcp_tool_fits_run(
    tool: &crate::mcp::McpTool,
    secrets: &crate::vault::SecretSet,
) -> bool {
    mcp_declaration_fits(tool) && !declaration_carries(tool, secrets)
}

/// Discovers one server's tools with the same deadline and credential rules a
/// Run uses.
pub(crate) async fn discover_server_tools(
    secrets: &Secrets,
    acting: Id,
    server: &neha_record::state::McpServerView,
    capabilities: &dyn RunMcpCapabilities,
) -> Result<DiscoveredMcpTools, McpDiscoveryFailure> {
    const DISCOVERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
    match server.transport() {
        McpTransport::StreamableHttp => {
            // Capture the cache generation before reading credentials or
            // contacting the server so any concurrent credential/config change
            // invalidates this write cleanly.
            let cache = capabilities.mcp_tools_cache();
            let generation = cache.map(McpToolsCache::generation);
            // The acting User's credential wins; the Space's answers otherwise.
            // A server with neither is still discovered anonymously.
            let mut credential = capabilities
                .selected_mcp_credential(secrets, server.server, acting)
                .await
                .map_err(credential_discovery_failure)?;
            let url = server.url.as_deref().ok_or(McpDiscoveryFailure::Failed)?;
            // A lazy-auth server answers the handshake and tool list
            // anonymously but refuses every call. Read the one declaration
            // that separates it from an optional-auth public server before
            // exposing its tools to the model.
            if credential.token().is_none()
                && crate::mcp::anonymous_requires_sign_in(
                    server,
                    capabilities.deployment_oauth_clients(),
                )
            {
                return Err(McpDiscoveryFailure::AuthRequired);
            }
            let cache_key = (server.server, acting);
            if let Some((tools, truncated)) =
                cache.and_then(|c| c.run_tools(cache_key, url, &server.headers, credential.token()))
            {
                return Ok(DiscoveredMcpTools {
                    tools,
                    truncated,
                    credential,
                });
            }
            let deadline = tokio::time::Instant::now() + DISCOVERY_TIMEOUT;
            let classify = |error: crate::mcp::McpError| match error {
                crate::mcp::McpError::NotConnected { .. } => McpDiscoveryFailure::AuthRequired,
                crate::mcp::McpError::Unreachable(_) => McpDiscoveryFailure::Unreachable,
                crate::mcp::McpError::RateLimited { .. }
                | crate::mcp::McpError::UpstreamUnavailable { .. }
                | crate::mcp::McpError::Protocol(_) => McpDiscoveryFailure::Failed,
            };
            let listed = tokio::time::timeout_at(
                deadline,
                http_tools(
                    url,
                    credential.token(),
                    &server.headers,
                    capabilities.security(),
                ),
            )
            .await;
            let (tools, truncated) = match listed {
                Ok(Ok(list)) => list,
                // A token the server refused may be revoked before its recorded
                // expiry: refresh once and retry the handshake once.
                Ok(Err(crate::mcp::McpError::NotConnected { status: 401 }))
                    if credential.is_oauth() =>
                {
                    let refreshed = crate::mcp::refresh_after_rejection(
                        secrets,
                        capabilities.oauth(),
                        server.server,
                        acting,
                        capabilities.security(),
                        capabilities.deployment_oauth_clients(),
                        &credential,
                    )
                    .await
                    .map_err(credential_discovery_failure)?;
                    let retried = tokio::time::timeout_at(
                        deadline,
                        http_tools(
                            url,
                            refreshed.token(),
                            &server.headers,
                            capabilities.security(),
                        ),
                    )
                    .await;
                    match retried {
                        Ok(Ok(list)) => {
                            credential = refreshed;
                            list
                        }
                        Ok(Err(error)) => return Err(classify(error)),
                        Err(_) => return Err(McpDiscoveryFailure::Unreachable),
                    }
                }
                Ok(Err(error)) => return Err(classify(error)),
                Err(_) => return Err(McpDiscoveryFailure::Unreachable),
            };
            let tools: std::sync::Arc<[crate::mcp::McpTool]> = tools.into();
            if let (Some(cache), Some(generation)) = (cache, generation) {
                cache.put_run_tools(
                    cache_key,
                    generation,
                    url.to_owned(),
                    server.headers.clone(),
                    credential.token(),
                    std::sync::Arc::clone(&tools),
                    truncated,
                );
            }
            Ok(DiscoveredMcpTools {
                tools,
                truncated,
                credential,
            })
        }
        // Space no longer launches a stdio server: a historical server is
        // refused with the fixed migration guidance, and a Run keeps the rest
        // of its tools.
        McpTransport::Stdio => Err(McpDiscoveryFailure::Refused(crate::mcp::STDIO_REFUSAL)),
    }
}

/// What applying one capability request contributes to its caller's append.
pub(crate) struct AppliedCapabilities {
    /// Official package install events, before the Bot's own events.
    pub(crate) install_drafts: Vec<EventDraft>,
    /// The Bot's component enablement and disablement events.
    pub(crate) component_drafts: Vec<EventDraft>,
    /// Credentials that leave atomically with replaced servers.
    pub(crate) secret_writes: Vec<SecretWrite>,
    /// The capability fields the command's answer carries.
    pub(crate) result: Value,
    /// Whether the call installed an official package.
    pub(crate) installed_any: bool,
    /// The Bot's enabled Skills after this call.
    pub(crate) skills: Vec<Id>,
    /// The Bot's enabled MCP servers after this call.
    pub(crate) mcps: Vec<Id>,
}

/// Returns whether one MCP server already has what it needs to be reached.
///
/// A server that needs no sign-in is connected; one that declares a sign-in or
/// has a configured OAuth client is connected once the Space or the acting
/// User holds a credential for it. When the Deployment snapshot could not be
/// read, an unproven server is reported unconnected unless a credential is
/// stored, so a failed read never claims a sign-in server is ready.
pub(crate) async fn mcp_connected(
    secrets: &crate::secrets::Secrets,
    server: &McpServerView,
    acting: Id,
    oauth_clients: Option<&[OAuthClientConfig]>,
) -> Result<bool, ApiError> {
    if let Some(oauth_clients) = oauth_clients
        && !crate::mcp::anonymous_requires_sign_in(server, oauth_clients)
    {
        return Ok(true);
    }
    let personal = secrets
        .has_mcp_credential(server.server, Some(acting))
        .await
        .map_err(|_| ApiError::internal("cannot read the MCP credential"))?;
    let space = secrets
        .has_mcp_credential(server.server, None)
        .await
        .map_err(|_| ApiError::internal("cannot read the MCP credential"))?;
    Ok(personal || space)
}

/// Builds the tools one run offers through the command surface's MCP capabilities.
///
/// `context_window` is the Run's Model window in tokens, so the Skills index can
/// keep its descriptions within a share of it; it is passed through to
/// `discover_tools` unchanged.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn offered_tools(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record_sql::store::RecordBackend,
    security: crate::config::SecurityPolicy,
    oauth: &crate::oauth::OAuthClient,
    deployment: &[crate::config::OAuthClientConfig],
    mcp_tools: Option<&crate::commands::mcp_discovery::McpToolsCache>,
    secrets: &Secrets,
    bot: Id,
    acting: Id,
    instructions_only: bool,
    solo_local: bool,
    screens: neha_bot::run::ScreenOffer,
    chat: Option<Id>,
    run: Option<Id>,
    links: Option<&dyn neha_bot::ports::BotLinksPort>,
    run_token: Option<&str>,
    context_window: u32,
    interactive_widgets: bool,
) -> OfferedTools {
    offered_tools_with(
        state,
        store,
        security,
        oauth,
        deployment,
        mcp_tools,
        secrets,
        bot,
        acting,
        instructions_only,
        solo_local,
        screens,
        chat,
        run,
        links,
        run_token,
        context_window,
        interactive_widgets,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn offered_tools_with(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record_sql::store::RecordBackend,
    security: crate::config::SecurityPolicy,
    oauth: &crate::oauth::OAuthClient,
    deployment: &[crate::config::OAuthClientConfig],
    mcp_tools: Option<&crate::commands::mcp_discovery::McpToolsCache>,
    secrets: &Secrets,
    bot: Id,
    acting: Id,
    instructions_only: bool,
    solo_local: bool,
    screens: neha_bot::run::ScreenOffer,
    chat: Option<Id>,
    run: Option<Id>,
    links: Option<&dyn neha_bot::ports::BotLinksPort>,
    run_token: Option<&str>,
    context_window: u32,
    interactive_widgets: bool,
    webhook_triggers: bool,
) -> OfferedTools {
    let mut offered = discover_tools(
        state,
        store,
        secrets,
        bot,
        acting,
        instructions_only,
        solo_local,
        screens,
        run,
        chat,
        links,
        run_token,
        &CommandMcp {
            security,
            oauth,
            deployment,
            mcp_tools,
        },
        context_window,
        interactive_widgets,
        webhook_triggers,
    )
    .await;
    // Thread history, Tasks and handoffs are available on Boards too. A 1:1
    // Chat keeps the read-only Group tools directly when cross-container reads
    // are allowed, and offers `list_my_groups` to a non-Primary Bot so it can
    // find its own Groups and Boards without a `load_tools` turn.
    let (in_group, cross_container_read, manages_space) =
        chat.map_or((false, false, false), |chat| {
            state.read().map_or((false, false, false), |state| {
                let in_group =
                    neha_record::state::StateAccess::is_threaded_container(&*state, chat);
                let cross_container_read = !in_group
                    && run.is_some_and(|run| {
                        state.runs.get(&run).is_some_and(|view| {
                            neha_record::state::cross_container_read_allowed(
                                &state, bot, acting, chat, view,
                            )
                        })
                    });
                (
                    in_group,
                    cross_container_read,
                    state.manages_space(bot, acting),
                )
            })
        });
    if !in_group {
        if cross_container_read {
            offered.tools.retain(|tool| {
                !matches!(
                    tool.name.as_str(),
                    neha_loop::tools::HANDOFF_TO_BOT
                        | neha_loop::tools::CANVAS_EDIT
                        | neha_loop::tools::TASK_CREATE
                        | neha_loop::tools::TASK_ATTACH
                        | neha_loop::tools::TASK_SET_STATE
                        | neha_loop::tools::TASK_PLAN
                        | neha_loop::tools::TASK_RELEASE
                        | neha_loop::tools::TASK_FAIL
                )
            });
            if !manages_space
                && !offered
                    .tools
                    .iter()
                    .any(|tool| tool.name == neha_loop::tools::LIST_MY_GROUPS)
            {
                offered.tools.push(neha_loop::tools::list_my_groups_spec());
            }
        } else {
            offered.tools.retain(|tool| {
                tool.name != neha_loop::tools::HANDOFF_TO_BOT
                    && !neha_loop::tools::is_task(&tool.name)
                    && !neha_loop::tools::GROUP_NAMES.contains(&tool.name.as_str())
                    && !neha_loop::tools::CANVAS_NAMES.contains(&tool.name.as_str())
            });
        }
    }
    // The Skill save and Bot template tools are offered on demand only to an
    // eligible owner 1:1 Chat. Each gate reads Hot state and fails closed; the
    // execution handlers re-check it. The loader schema is added when a group
    // is present but nothing else already offered it.
    let skill_open = skill_save::skill_save_tools_open(state, bot, acting, chat, run);
    let template_open = bot_template::bot_template_tools_open(state, bot, acting, chat, run);
    let containers_open =
        self_containers::self_containers_tools_open(state, bot, acting, chat, run);
    attach_authoring_groups(&mut offered, skill_open, template_open, containers_open);
    offered
}

/// Adds the on-demand authoring groups one Run may load.
///
/// The caller decides each group's gate. The loader schema is added when the
/// catalog needs a loader and no other group already offered it, so a Run can
/// never see a group line without `load_tools` to load it.
pub(crate) fn attach_authoring_groups(
    offered: &mut OfferedTools,
    skill_open: bool,
    template_open: bool,
    containers_open: bool,
) {
    if skill_open {
        offered.mcp = offered.mcp.clone().with_skill_group();
    }
    if template_open {
        offered.mcp = offered.mcp.clone().with_template_group();
    }
    if containers_open {
        offered.mcp = offered.mcp.clone().with_containers_group();
    }
    if offered.mcp.needs_loader()
        && !offered
            .tools
            .iter()
            .any(|tool| tool.name == neha_loop::tools::LOAD_TOOLS)
    {
        offered.tools.push(neha_loop::tools::load_tools_spec());
    }
}
