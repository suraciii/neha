//! A Chat can propose exactly one HTTP endpoint. Only preflight contacts it;
//! the Bot update rebuilds the approved bytes and owns the only append.

use std::collections::BTreeMap;

use neha::id::Id;
use neha::plugin::{UrlPluginInput, UrlPreviewRequest};
use neha::record::{Author, EventDraft, EventKind, McpScope, McpServerAdded, PinnedMcpUrlApproval};
use neha_loop::tools::InstallMcpUrlArgs;
use neha_record::state::McpServerView;
use serde_json::{Value, json};

use super::super::PluginsEnv;
use super::super::mcp_discovery::{AppliedCapabilities, mcp_connected};
use super::super::remote_mcp_url::{
    check_mcp_allowed_domain, check_url_policy, clean_preview_text, discovery_error,
};
use super::{
    PreparedInstall, plan_package_install, prepare_install, read_url_plugin, resolve_url_plugin,
};
use crate::error::ApiError;
use crate::identity::Account;
use crate::plugins::{normalize_plugin_name, url_source_identity};
use crate::seam::DeploymentPluginSnapshot;

fn is_local_name(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost" || host.ends_with(".localhost")
}

pub(in crate::commands) async fn policy(
    context: &PluginsEnv<'_>,
    url: &str,
) -> Result<DeploymentPluginSnapshot, ApiError> {
    if !McpServerAdded::valid_conversation_url(url) {
        return Err(ApiError::invalid_argument("invalid remote MCP URL"));
    }
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| ApiError::invalid_argument("invalid remote MCP URL"))?;
    let host = parsed.host_str().unwrap_or_default();
    let security = &context.core.config.policy.security;
    if !neha_net::net::endpoint_is_allowed(security, host, false)
        || (is_local_name(host)
            && !security.allow_private_endpoints
            && security.outbound_proxy.is_none()
            && !security
                .outbound_allowlist
                .iter()
                .any(|entry| entry.matches_host(host)))
    {
        return Err(ApiError::forbidden(
            crate::discovery::DiscoveryError::PolicyRefused.to_string(),
        ));
    }
    let deployment = context.plugins.snapshot(context.core.config).await?;
    check_url_policy(&deployment.plugins, false)?;
    check_mcp_allowed_domain(&deployment.allowed_mcp_domains, url)?;
    Ok(deployment)
}

struct Existing {
    pin: PinnedMcpUrlApproval,
    server: McpServerView,
    bound: bool,
}

fn changed() -> ApiError {
    ApiError::conflict("the MCP plugin or its Bot binding changed; review the request again")
}

/// Compare normalized identities but keep the precise endpoint for OAuth and
/// the package digest. An installed package is an inline URL plugin only when
/// both its source and its recorded identity are that URL; a repository or
/// index package whose source happens to be a URL is not one.
fn lookup(
    context: &PluginsEnv<'_>,
    acting: Id,
    bot: Id,
    url: &str,
    name: Option<&str>,
) -> Result<(String, Option<Existing>), ApiError> {
    let identity = url_source_identity(url).ok_or_else(changed)?;
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if !state
        .users
        .get(&acting)
        .is_some_and(|user| user.role.administers())
    {
        return Err(ApiError::forbidden(
            "only an Admin can install a plugin; offer a Plugins preview instead",
        ));
    }
    let target = state
        .owned_bot(bot, acting)
        .ok_or_else(|| ApiError::forbidden("choose a Bot you own"))?;
    let mut matches = state.plugins.iter().filter(|p| {
        p.source_identity.as_ref() == Some(&identity)
            && url_source_identity(&p.source).as_ref() == Some(&identity)
    });
    let Some(plugin) = matches.next() else {
        if let Some(name) = name {
            if state.plugins.iter().any(|p| p.name == name) {
                return Err(ApiError::conflict(
                    "another plugin uses this name; choose a different name",
                ));
            }
            // Refuse the name the installer would skip before asking for consent.
            let server = format!("{}-mcp", name.replace('.', "-"));
            if state.mcp_named(&server).is_some() {
                return Err(ApiError::conflict(format!(
                    "an MCP server is already named `{server}`; choose a different name"
                )));
            }
        }
        return Ok((target.name.clone(), None));
    };
    if !plugin.enabled {
        return Err(ApiError::conflict(
            "the plugin is installed but disabled in this Space; first re-enable it in Plugins",
        ));
    }
    let [id] = plugin.servers.as_slice() else {
        return Err(changed());
    };
    let server = state.mcp(*id).ok_or_else(changed)?;
    if matches.next().is_some()
        || !plugin.skills.is_empty()
        || server.plugin != Some(plugin.plugin)
        || server.scope != McpScope::Space
        || server.url.as_deref().and_then(url_source_identity).as_ref() != Some(&identity)
    {
        return Err(changed());
    }
    let pin = PinnedMcpUrlApproval {
        url: url.to_owned(),
        name: plugin.name.clone(),
        version: plugin.version.clone(),
        description: None,
        homepage: None,
        auth_required: server.auth_required,
        digest: plugin.digest.clone(),
        bot_id: bot,
        existing_plugin: Some(plugin.plugin),
    };
    Ok((
        target.name.clone(),
        Some(Existing {
            pin,
            server: server.clone(),
            bound: target.mcps.contains(id),
        }),
    ))
}

/// No approval is necessary only for a completely read-only repeat.
pub(in crate::commands) async fn preflight(
    context: &PluginsEnv<'_>,
    acting: Id,
    bot: Id,
    url: &str,
    name: Option<&str>,
) -> Result<Option<(PinnedMcpUrlApproval, String)>, ApiError> {
    let deployment = policy(context, url).await?;
    let name = name
        .map(normalize_plugin_name)
        .transpose()
        .map_err(ApiError::invalid_argument)?;
    let (target, existing) = lookup(context, acting, bot, url, name.as_deref())?;
    let (pin, action, tools) = if let Some(found) = existing {
        if found.bound {
            return Ok(None);
        }
        (
            found.pin,
            "Enable installed plugin",
            "No reinstall or new probe.".to_owned(),
        )
    } else {
        let details = crate::discovery::read_remote_mcp_details(
            url,
            &context.core.config.policy.security,
            crate::discovery::DiscoveryOptions {
                allowed_domains: &deployment.allowed_mcp_domains,
                fetch_icon: false,
            },
        )
        .await
        .map_err(discovery_error)?;
        let request = UrlPreviewRequest {
            url: url.to_owned(),
            name,
            version: None,
            description: None,
            homepage: None,
            headers: BTreeMap::new(),
            auth_required: None,
            from_public_directory: false,
            directory_query: None,
        };
        let input = resolve_url_plugin(&request, &details)?;
        let read = read_url_plugin(&input)?;
        if lookup(context, acting, bot, url, Some(&input.name))?
            .1
            .is_some()
        {
            return Err(changed());
        }
        let tools = if !details.tools.is_empty() {
            let names = details
                .tools
                .iter()
                .take(8)
                .filter_map(|tool| clean_preview_text(&tool.name, 48))
                .collect::<Vec<_>>();
            if names.is_empty() {
                format!("{} tools reported.", details.tools.len())
            } else {
                format!(
                    "{} tools reported: {}.",
                    details.tools.len(),
                    names.join(", ")
                )
            }
        } else if details.auth_required {
            "Tool list requires sign-in.".to_owned()
        } else {
            "No tools verified; the server may be unreachable.".to_owned()
        };
        let pin = PinnedMcpUrlApproval {
            url: input.url,
            name: input.name,
            version: input.version,
            description: input.description,
            homepage: input.homepage,
            auth_required: input.auth_required,
            digest: read.digest,
            bot_id: bot,
            existing_plugin: None,
        };
        (pin, "Install in this Space and enable", tools)
    };
    let sign_in = if pin.auth_required || deployment.oauth_clients.iter().any(|c| c.matches(url)) {
        "Sign-in required."
    } else {
        "No sign-in indicated."
    };
    let target = clean_preview_text(&target, 64).unwrap_or_else(|| "Bot".to_owned());
    let summary = format!(
        "{action} {} for {target} ({bot})\n{url}\n{sign_in} {tools}",
        pin.name
    );
    pin.validate().map_err(ApiError::invalid_argument)?;
    Ok(Some((pin, summary)))
}

impl Existing {
    async fn result(
        &self,
        context: &PluginsEnv<'_>,
        acting: Id,
        deployment: &DeploymentPluginSnapshot,
    ) -> Result<Value, ApiError> {
        let connected = mcp_connected(
            context.secrets.provider_keys,
            &self.server,
            acting,
            Some(self.pin.bot_id),
            Some(&deployment.oauth_clients),
        )
        .await?;
        Ok(json!({
            "plugin_id":self.pin.existing_plugin, "name":self.pin.name, "url":self.server.url,
            "server_id": self.server.server, "server_name":self.server.name, "bot_id":self.pin.bot_id,
            "already_installed":true, "enabled_for_bot":true, "needs_connection":!connected,
        }))
    }
}

/// Runs under the same roles, management, and library locks as a Bot update.
pub(in crate::commands) async fn already_bound(
    context: &PluginsEnv<'_>,
    account: &Account,
    bot: Id,
    url: &str,
) -> Result<Value, ApiError> {
    let deployment = policy(context, url).await?;
    let (_, existing) = lookup(context, account.id, bot, url, None)?;
    existing
        .filter(|p| p.bound)
        .ok_or_else(changed)?
        .result(context, account.id, &deployment)
        .await
}

pub(in crate::commands) struct PreparedUrlPlugin {
    pin: PinnedMcpUrlApproval,
    install: Option<PreparedInstall>,
}

impl PreparedUrlPlugin {
    pub(in crate::commands) fn name(&self) -> &str {
        &self.pin.name
    }

    /// Reconstruct the exact package without probing again or accepting headers.
    pub(in crate::commands) fn new(
        pin: PinnedMcpUrlApproval,
        args: &InstallMcpUrlArgs,
        primary: Id,
    ) -> Result<Self, ApiError> {
        if pin.url != args.url || pin.bot_id != args.bot.unwrap_or(primary) {
            return Err(changed());
        }
        let install = if pin.existing_plugin.is_some() {
            None
        } else {
            if let Some(name) = &args.name
                && normalize_plugin_name(name).as_ref() != Ok(&pin.name)
            {
                return Err(changed());
            }
            let read = read_url_plugin(&UrlPluginInput {
                url: pin.url.clone(),
                name: pin.name.clone(),
                version: pin.version.clone(),
                description: pin.description.clone(),
                homepage: pin.homepage.clone(),
                auth_required: pin.auth_required,
                headers: BTreeMap::new(),
                icon: None,
                from_public_directory: false,
                directory_query: None,
            })?;
            Some(prepare_install(read, Some(&pin.digest))?)
        };
        Ok(Self { pin, install })
    }

    /// The caller holds the Bot and library locks. Never replace a package or
    /// enable another component whose name happened to match the approved one.
    pub(in crate::commands) async fn apply(
        &self,
        context: &PluginsEnv<'_>,
        account: &Account,
        bot: Id,
    ) -> Result<AppliedCapabilities, ApiError> {
        let pin = &self.pin;
        if bot != pin.bot_id {
            return Err(changed());
        }
        let deployment = policy(context, &pin.url).await?;
        let (_, existing) = lookup(context, account.id, bot, &pin.url, Some(&pin.name))?;
        let (result, server, install_drafts) = match (&self.install, existing) {
            (None, Some(found)) if &found.pin == pin && !found.bound => (
                found.result(context, account.id, &deployment).await?,
                found.server.server,
                Vec::new(),
            ),
            (Some(package), None) => {
                let install = plan_package_install(context, account, package, None).await?;
                let [server] = install.servers.as_slice() else {
                    return Err(changed());
                };
                if !install.skipped.is_empty()
                    || !install.secret_writes.is_empty()
                    || !install.skills.is_empty()
                {
                    return Err(changed());
                }
                let needs = pin.auth_required
                    || deployment.oauth_clients.iter().any(|c| c.matches(&pin.url));
                let result = json!({
                    "plugin_id":install.result["plugin"], "name":pin.name, "url":pin.url,
                    "server_id":server, "server_name":install.result["servers"][0]["name"], "bot_id":bot,
                    "already_installed":false, "enabled_for_bot":true, "needs_connection":needs,
                });
                (result, *server, install.drafts)
            }
            _ => return Err(changed()),
        };
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let target = state.owned_bot(bot, account.id).ok_or_else(changed)?;
        let mut mcps = target.mcps.clone();
        mcps.push(server);
        Ok(AppliedCapabilities {
            installed_any: self.install.is_some(),
            install_drafts,
            component_drafts: vec![EventDraft::new(
                EventKind::BotMcpEnabled,
                Author::User(account.id),
                json!({"bot":bot,"server":server}),
            )],
            secret_writes: Vec::new(),
            result,
            skills: target.skills.clone(),
            mcps,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_url_rebuild_checks_the_package_and_target_without_network() {
        let primary = Id::new();
        let mut args = InstallMcpUrlArgs {
            url: "https://example.test/Tools/".to_owned(),
            name: None,
            bot: None,
        };
        let input = UrlPluginInput {
            url: args.url.clone(),
            name: "tools".to_owned(),
            version: None,
            description: None,
            homepage: None,
            headers: BTreeMap::new(),
            auth_required: true,
            icon: None,
            from_public_directory: false,
            directory_query: None,
        };
        let read = read_url_plugin(&input).unwrap();
        let mut pin = PinnedMcpUrlApproval {
            url: input.url,
            name: input.name,
            version: input.version,
            description: input.description,
            homepage: input.homepage,
            auth_required: input.auth_required,
            digest: read.digest,
            bot_id: primary,
            existing_plugin: None,
        };
        PreparedUrlPlugin::new(pin.clone(), &args, primary).unwrap();
        pin.auth_required = false;
        assert!(PreparedUrlPlugin::new(pin.clone(), &args, primary).is_err());
        pin.auth_required = true;
        args.bot = Some(Id::new());
        assert!(PreparedUrlPlugin::new(pin, &args, primary).is_err());
    }
}
