//! Installing Plugins and binding Plugins and Skills when a Bot is created or
//! updated from the Primary Bot's Space management tools.
//!
//! The official packages are read before the caller takes any global lock, the
//! same way a Bot template import prepares them. Every install, Bot change,
//! and component enablement then lands in the caller's one atomic append.

use std::collections::{HashMap, HashSet};

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, McpScope, SkillLibrary};
use neha_loop::tools::normalize_capability_names;
use neha_record::state::{McpServerView, PluginView, SkillView};
use neha_record_sql::store::SecretWrite;
use serde_json::{Value, json};

use crate::config::OAuthClientConfig;
use crate::error::ApiError;
use crate::identity::Account;

use super::plugins::{InstalledOfficial, OfficialInstall, install_official, read_official_install};
use super::{BotsEnv, replay_owned};

/// The Plugins and Skills one Bot creation or update asks to change.
#[derive(Clone, Debug, Default)]
pub(super) struct BotCapabilities {
    /// Plugins to install when official and enable for the Bot.
    pub(super) enable_plugins: Vec<String>,
    /// Plugins to stop using on the Bot; the Space keeps the package.
    pub(super) disable_plugins: Vec<String>,
    /// Skills to enable for the Bot.
    pub(super) enable_skills: Vec<String>,
    /// Skills to disable for the Bot.
    pub(super) disable_skills: Vec<String>,
}

impl BotCapabilities {
    /// Returns whether the call asks for any Plugin or Skill change.
    pub(super) fn is_requested(&self) -> bool {
        !self.enable_plugins.is_empty()
            || !self.disable_plugins.is_empty()
            || !self.enable_skills.is_empty()
            || !self.disable_skills.is_empty()
    }
}

/// One requested Plugin's pre-lock official package read.
enum PreparedPlugin {
    /// The package was read and validated; install it under the locks.
    Ready(Box<OfficialInstall>),
    /// The package could not be read for a reason the caller should see.
    Refused(ApiError),
}

/// The read-only work a capability call does before it takes any global lock.
pub(super) struct PreparedCapabilities {
    /// A single URL-only installation, never resolved through the official catalog.
    pub(super) mcp_url: Option<Box<super::plugins::conversation::PreparedUrlPlugin>>,
    /// The official packages that may need installing, by requested name.
    official: HashMap<String, PreparedPlugin>,
    /// The Deployment OAuth clients used to judge whether a server needs sign-in.
    oauth_clients: Option<Vec<OAuthClientConfig>>,
}

/// Reads every requested Plugin's official package before the caller locks.
///
/// Only an Admin can install an official package. A package a Deployment hides
/// or disables, or one whose role ended, keeps its refusal for the locked
/// section so the caller learns the exact reason there.
pub(super) async fn prepare_capabilities(
    context: &BotsEnv<'_>,
    account: &Account,
    plugin_names: &[String],
) -> Result<PreparedCapabilities, ApiError> {
    let oauth_clients = context
        .plugins
        .snapshot(context.core.config)
        .await
        .ok()
        .map(|snapshot| snapshot.oauth_clients);
    let mut official = HashMap::new();
    for name in plugin_names {
        if official.contains_key(name)
            || !account.is_admin
            || neha::builtin_plugins::find(name).is_none()
        {
            continue;
        }
        match read_official_install(&context.plugins_env(), account, name).await {
            Ok(install) => {
                official.insert(name.clone(), PreparedPlugin::Ready(Box::new(install)));
            }
            Err(error)
                if matches!(
                    error.code(),
                    ErrorCode::InvalidArgument | ErrorCode::NotFound | ErrorCode::Forbidden
                ) =>
            {
                official.insert(name.clone(), PreparedPlugin::Refused(error));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(PreparedCapabilities {
        mcp_url: None,
        official,
        oauth_clients,
    })
}

/// What applying one capability request contributes to its caller's append.
pub(super) struct AppliedCapabilities {
    /// Official package install events, before the Bot's own events.
    pub(super) install_drafts: Vec<EventDraft>,
    /// The Bot's component enablement and disablement events.
    pub(super) component_drafts: Vec<EventDraft>,
    /// Credentials that leave atomically with replaced servers.
    pub(super) secret_writes: Vec<SecretWrite>,
    /// The capability fields the command's answer carries.
    pub(super) result: Value,
    /// Whether the call installed an official package.
    pub(super) installed_any: bool,
    /// The Bot's enabled Skills after this call.
    pub(super) skills: Vec<Id>,
    /// The Bot's enabled MCP servers after this call.
    pub(super) mcps: Vec<Id>,
}

/// One installed package's Skill and MCP component identifiers.
#[derive(Clone, Debug, Default)]
struct Components {
    servers: Vec<Id>,
    skills: Vec<Id>,
}

/// One requested Plugin resolved against the locked library.
struct ResolvedPlugin {
    name: String,
    components: Components,
}

/// The library snapshot one capability call plans against.
struct Catalog {
    plugins: Vec<PluginView>,
    skills: Vec<SkillView>,
    mcps: Vec<McpServerView>,
}

impl Catalog {
    fn plugin(&self, entry: &str) -> Option<&PluginView> {
        if let Ok(id) = entry.parse::<Id>()
            && let Some(view) = self.plugins.iter().find(|view| view.plugin == id)
        {
            return Some(view);
        }
        self.plugins.iter().find(|view| view.name == entry)
    }

    fn offers(&self, plugin: Option<Id>) -> bool {
        plugin.is_none_or(|plugin| {
            self.plugins
                .iter()
                .any(|view| view.plugin == plugin && view.enabled)
        })
    }

    fn skill(&self, id: Id) -> Option<&SkillView> {
        self.skills.iter().find(|view| view.id == id)
    }

    fn mcp(&self, id: Id) -> Option<&McpServerView> {
        self.mcps.iter().find(|view| view.server == id)
    }
}

/// One Skill resolved for a Bot change.
#[derive(Clone, Debug)]
struct ResolvedSkill {
    id: Id,
    name: String,
    has_scripts: bool,
}

/// Checks one existing Skill against the Bot's ownership and package rules.
fn resolve_existing_skill(
    catalog: &Catalog,
    skill: &SkillView,
    target: Option<Id>,
    offered_only: bool,
) -> Result<ResolvedSkill, ApiError> {
    if skill.library == SkillLibrary::Bot && skill.bot != target {
        return Err(ApiError::forbidden(
            "a Bot enables only its own skills and the Space's",
        ));
    }
    if offered_only && !catalog.offers(skill.plugin) {
        return Err(ApiError::invalid_argument(format!(
            "the plugin that offers skill `{}` is disabled in this Space",
            skill.name
        )));
    }
    Ok(ResolvedSkill {
        id: skill.id,
        name: skill.name.clone(),
        has_scripts: !skill.scripts.is_empty(),
    })
}

/// Resolves one Skill identifier against the library and packages installed
/// earlier in the same call.
fn resolve_skill_id(
    catalog: &Catalog,
    new_metadata: &NewMetadata,
    id: Id,
    target: Option<Id>,
    offered_only: bool,
) -> Result<ResolvedSkill, ApiError> {
    if let Some(skill) = catalog.skill(id) {
        return resolve_existing_skill(catalog, skill, target, offered_only);
    }
    if let Some(brief) = new_metadata.skills.get(&id) {
        return Ok(ResolvedSkill {
            id,
            name: brief.name.clone(),
            has_scripts: brief.has_scripts,
        });
    }
    Err(ApiError::not_found(format!(
        "no skill with identifier `{id}` is available to this Bot"
    )))
}

/// Resolves one Skill name or identifier, including Skills an install earlier
/// in the same call just added.
fn resolve_skill_entry(
    catalog: &Catalog,
    new_metadata: &NewMetadata,
    entry: &str,
    target: Option<Id>,
    offered_only: bool,
) -> Result<ResolvedSkill, ApiError> {
    if let Ok(id) = entry.parse::<Id>()
        && (catalog.skill(id).is_some() || new_metadata.skills.contains_key(&id))
    {
        return resolve_skill_id(catalog, new_metadata, id, target, offered_only);
    }
    let existing = catalog
        .skills
        .iter()
        .filter(|skill| skill.name == entry)
        .filter(|skill| match skill.library {
            SkillLibrary::Space => true,
            SkillLibrary::Bot => skill.bot == target,
        })
        .collect::<Vec<_>>();
    let installed = new_metadata
        .skills
        .iter()
        .filter(|(_, brief)| brief.name == entry)
        .collect::<Vec<_>>();
    match (existing.as_slice(), installed.as_slice()) {
        ([], []) => Err(ApiError::not_found(format!(
            "no skill named `{entry}` is available to this Bot"
        ))),
        ([skill], []) => resolve_existing_skill(catalog, skill, target, offered_only),
        ([], [(id, brief)]) => Ok(ResolvedSkill {
            id: **id,
            name: brief.name.clone(),
            has_scripts: brief.has_scripts,
        }),
        _ => Err(ApiError::invalid_argument(format!(
            "more than one skill is named `{entry}`; name the skill by id"
        ))),
    }
}

/// Names and facts of components a Plugin install is adding in this call.
#[derive(Default)]
struct NewMetadata {
    skills: HashMap<Id, SkillBrief>,
    servers: HashMap<Id, ServerBrief>,
}

#[derive(Clone)]
struct SkillBrief {
    name: String,
    has_scripts: bool,
}

#[derive(Clone)]
struct ServerBrief {
    auth_required: bool,
    url: Option<String>,
}

impl NewMetadata {
    fn add_installed(&mut self, installed: &InstalledOfficial) {
        for skill in &installed.skill_views {
            self.skills.insert(
                skill.id,
                SkillBrief {
                    name: skill.name.clone(),
                    has_scripts: skill.has_scripts,
                },
            );
        }
        for server in &installed.server_views {
            self.servers.insert(
                server.id,
                ServerBrief {
                    auth_required: server.auth_required,
                    url: server.url.clone(),
                },
            );
        }
    }
}

/// Trims, deduplicates, and bounds one requested name list.
fn checked_names(raw: &[String], field: &str) -> Result<Vec<String>, ApiError> {
    normalize_capability_names(raw, field).map_err(ApiError::invalid_argument)
}

/// Returns whether executing this capability request needs a confirmation
/// card under the locked State.
///
/// A new Bot's request needs none only when every requested Plugin is already
/// installed, enabled, scriptless, and MCP-free, and every requested Skill is
/// an installed scriptless Skill. Every update needs one. The execution side
/// compares this with whether this action had an approved card, so a State
/// change between the gate and the append cannot turn a no-card approval into
/// an install or a riskier binding.
fn capability_change_needs_confirmation(
    catalog: &Catalog,
    target: Option<Id>,
    enable_plugins: &[String],
    enable_skills: &[String],
    official: &HashMap<String, PreparedPlugin>,
) -> bool {
    if target.is_some() {
        return true;
    }
    let plugin_risky = enable_plugins
        .iter()
        .any(|entry| match catalog.plugin(entry) {
            Some(view) => {
                view.enabled
                    && (!view.servers.is_empty()
                        || view.skills.iter().any(|skill| {
                            catalog
                                .skill(*skill)
                                .is_some_and(|skill| !skill.scripts.is_empty())
                        }))
            }
            None => matches!(official.get(entry), Some(PreparedPlugin::Ready(_))),
        });
    if plugin_risky {
        return true;
    }
    let empty = NewMetadata::default();
    enable_skills.iter().any(|entry| {
        resolve_skill_entry(catalog, &empty, entry, target, true)
            .ok()
            .is_some_and(|skill| skill.has_scripts)
    })
}

/// Applies one Bot's Plugin and Skill changes against the locked library.
///
/// `target` names the Bot an update changes, or `None` for a new Bot the
/// same append creates. The caller holds `roles`, `management`, `library`,
/// `approvals`, and `computer_assignments` (or the Bot handler's narrower
/// increasing subset) so the plan and its drafts see one library.
pub(super) async fn apply_bot_capabilities(
    context: &BotsEnv<'_>,
    account: &Account,
    bot: Id,
    target: Option<Id>,
    capabilities: &BotCapabilities,
    prepared: &mut PreparedCapabilities,
    approved: bool,
) -> Result<AppliedCapabilities, ApiError> {
    if let Some(url) = prepared.mcp_url.as_deref() {
        if !approved || target != Some(bot) {
            return Err(ApiError::forbidden(
                "adding an MCP URL requires a one-time approval",
            ));
        }
        return url.apply(&context.plugins_env(), account, bot).await;
    }
    let enable_plugins = checked_names(&capabilities.enable_plugins, "enable_plugins")?;
    let disable_plugins = checked_names(&capabilities.disable_plugins, "disable_plugins")?;
    let enable_skills = checked_names(&capabilities.enable_skills, "enable_skills")?;
    let disable_skills = checked_names(&capabilities.disable_skills, "disable_skills")?;

    let (catalog, existing_skills, existing_mcps) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let (existing_skills, existing_mcps) = match target {
            Some(bot) => {
                let view = state
                    .bots
                    .get(&bot)
                    .ok_or_else(|| ApiError::not_found("no such Bot"))?;
                (view.skills.clone(), view.mcps.clone())
            }
            None => (Vec::new(), Vec::new()),
        };
        (
            Catalog {
                plugins: state.plugins.clone(),
                skills: state.skills.clone(),
                mcps: state.mcps.clone(),
            },
            existing_skills,
            existing_mcps,
        )
    };

    let mut new_metadata = NewMetadata::default();
    if capability_change_needs_confirmation(
        &catalog,
        target,
        &enable_plugins,
        &enable_skills,
        &prepared.official,
    ) && !approved
    {
        return Err(ApiError::conflict(
            "the Plugins or Skills changed after this action was approved; run the request again to review the change",
        ));
    }
    let mut install_drafts = Vec::new();
    let mut secret_writes = Vec::new();
    let mut installed_plugins = Vec::new();
    let mut enabled_plugins = Vec::new();
    let mut resolved_enabled = Vec::new();
    let mut seen_enabled_plugins = HashSet::new();

    for entry in &enable_plugins {
        let (name, components) = match catalog.plugin(entry) {
            Some(view) => {
                if !view.enabled {
                    return Err(ApiError::invalid_argument(format!(
                        "the plugin `{}` is installed but disabled in this Space; enable it in Plugins or ask an Admin",
                        view.name
                    )));
                }
                (
                    view.name.clone(),
                    Components {
                        servers: view.servers.clone(),
                        skills: view.skills.clone(),
                    },
                )
            }
            None => match prepared.official.remove(entry) {
                Some(PreparedPlugin::Ready(install)) => {
                    let installed =
                        install_official(&context.plugins_env(), account, &install).await?;
                    if !installed.skipped.is_empty() {
                        return Err(ApiError::invalid_argument(format!(
                            "the official plugin `{entry}` could not be installed completely: {}",
                            installed.skipped.join("; ")
                        )));
                    }
                    new_metadata.add_installed(&installed);
                    install_drafts.extend(installed.drafts);
                    secret_writes.extend(installed.secret_writes);
                    installed_plugins.push(entry.clone());
                    (
                        entry.clone(),
                        Components {
                            servers: installed.servers,
                            skills: installed.skills,
                        },
                    )
                }
                Some(PreparedPlugin::Refused(error)) => return Err(error),
                None => {
                    if neha::builtin_plugins::find(entry).is_some() {
                        if !account.is_admin {
                            return Err(ApiError::forbidden(format!(
                                "only an Admin can install the official plugin `{entry}`; ask an Admin to install and enable it"
                            )));
                        }
                        return Err(ApiError::invalid_argument(format!(
                            "the official plugin `{entry}` is not available from this Space's built-in directory"
                        )));
                    }
                    return Err(ApiError::invalid_argument(format!(
                        "no installed plugin is named `{entry}` and no official built-in plugin has that name"
                    )));
                }
            },
        };
        if !seen_enabled_plugins.insert(name.clone()) {
            continue;
        }
        enabled_plugins.push(name.clone());
        resolved_enabled.push(ResolvedPlugin { name, components });
    }

    let mut disabled_plugins = Vec::new();
    let mut resolved_disabled = Vec::new();
    let mut seen_disabled_plugins = HashSet::new();
    for entry in &disable_plugins {
        let view = catalog.plugin(entry).ok_or_else(|| {
            ApiError::invalid_argument(format!("no installed plugin is named `{entry}`"))
        })?;
        if seen_enabled_plugins.contains(&view.name) {
            return Err(ApiError::invalid_argument(format!(
                "a Bot update enables and disables the same plugin `{}`",
                view.name
            )));
        }
        if !seen_disabled_plugins.insert(view.name.clone()) {
            continue;
        }
        disabled_plugins.push(view.name.clone());
        resolved_disabled.push(ResolvedPlugin {
            name: view.name.clone(),
            components: Components {
                servers: view.servers.clone(),
                skills: view.skills.clone(),
            },
        });
    }

    let mut explicit_enable_skills = Vec::new();
    let mut seen_explicit_skills = HashSet::new();
    for entry in &enable_skills {
        let skill = resolve_skill_entry(&catalog, &new_metadata, entry, target, true)?;
        if seen_explicit_skills.insert(skill.id) {
            explicit_enable_skills.push(skill.id);
        }
    }
    let mut explicit_disable_skills = Vec::new();
    let mut seen_disabled_skills = HashSet::new();
    for entry in &disable_skills {
        let skill = resolve_skill_entry(&catalog, &new_metadata, entry, target, false)?;
        if seen_explicit_skills.contains(&skill.id) {
            return Err(ApiError::invalid_argument(format!(
                "a Bot update enables and disables the same skill `{}`",
                skill.name
            )));
        }
        if seen_disabled_skills.insert(skill.id) {
            explicit_disable_skills.push(skill.id);
        }
    }

    let mut enable_servers = Vec::new();
    let mut enable_skills_all = Vec::new();
    for plugin in &resolved_enabled {
        for server in &plugin.components.servers {
            push_unique(&mut enable_servers, *server);
        }
        for skill in &plugin.components.skills {
            push_unique(&mut enable_skills_all, *skill);
        }
    }
    for skill in &explicit_enable_skills {
        push_unique(&mut enable_skills_all, *skill);
    }
    let mut disable_servers = Vec::new();
    let mut disable_skills_all = Vec::new();
    for plugin in &resolved_disabled {
        for server in &plugin.components.servers {
            push_unique(&mut disable_servers, *server);
        }
        for skill in &plugin.components.skills {
            push_unique(&mut disable_skills_all, *skill);
        }
    }
    for skill in &explicit_disable_skills {
        push_unique(&mut disable_skills_all, *skill);
    }
    if let Some(shared) = enable_servers
        .iter()
        .find(|server| disable_servers.contains(server))
    {
        return Err(ApiError::invalid_argument(format!(
            "a Bot update enables and disables the same MCP server `{shared}`"
        )));
    }
    if let Some(shared) = enable_skills_all
        .iter()
        .find(|skill| disable_skills_all.contains(skill))
    {
        return Err(ApiError::invalid_argument(format!(
            "a Bot update enables and disables the same skill `{shared}`"
        )));
    }
    // Every Skill a plugin brings passes the same ownership and package rules
    // as one the caller names explicitly.
    for skill in &enable_skills_all {
        resolve_skill_id(&catalog, &new_metadata, *skill, target, true)?;
    }
    for skill in &disable_skills_all {
        resolve_skill_id(&catalog, &new_metadata, *skill, target, false)?;
    }

    // Every server a Bot may call must still be the Space's or its owner's.
    for server in &enable_servers {
        if let Some(view) = catalog.mcp(*server) {
            match view.scope {
                McpScope::Space => {}
                McpScope::User if view.user == Some(account.id) => {}
                McpScope::User => {
                    return Err(ApiError::forbidden(
                        "a Bot uses only the Space's MCP servers and its own User's",
                    ));
                }
            }
        } else if !new_metadata.servers.contains_key(server) {
            return Err(ApiError::internal(
                "a plugin's MCP server is missing from the library",
            ));
        }
    }

    // Check the names the Bot ends with: two Skills under one name would make
    // the skill named by the model ambiguous.
    let mut final_skills = existing_skills.clone();
    final_skills.retain(|skill| !disable_skills_all.contains(skill));
    for skill in &enable_skills_all {
        push_unique(&mut final_skills, *skill);
    }
    let mut names = HashMap::<String, Id>::new();
    for skill in &final_skills {
        let Some(name) = skill_name(&catalog, &new_metadata, *skill) else {
            continue;
        };
        if let Some(other) = names.insert(name.to_owned(), *skill)
            && other != *skill
        {
            return Err(ApiError::invalid_argument(
                "the Bot already has a skill under this name",
            ));
        }
    }

    let mut component_drafts = Vec::new();
    let mut working_skills = existing_skills.clone();
    let mut working_mcps = existing_mcps.clone();
    for plugin in &resolved_disabled {
        for server in &plugin.components.servers {
            if working_mcps.contains(server) {
                working_mcps.retain(|current| current != server);
                component_drafts.push(EventDraft::new(
                    EventKind::BotMcpDisabled,
                    Author::User(account.id),
                    json!({"bot": bot, "server": server}),
                ));
            }
        }
        for skill in &plugin.components.skills {
            if working_skills.contains(skill) {
                working_skills.retain(|current| current != skill);
                component_drafts.push(EventDraft::new(
                    EventKind::BotSkillDisabled,
                    Author::User(account.id),
                    json!({"bot": bot, "skill": skill}),
                ));
            }
        }
    }
    for skill in &explicit_disable_skills {
        if working_skills.contains(skill) {
            working_skills.retain(|current| current != skill);
            component_drafts.push(EventDraft::new(
                EventKind::BotSkillDisabled,
                Author::User(account.id),
                json!({"bot": bot, "skill": skill}),
            ));
        }
    }
    for plugin in &resolved_enabled {
        for server in &plugin.components.servers {
            if !working_mcps.contains(server) {
                working_mcps.push(*server);
                component_drafts.push(EventDraft::new(
                    EventKind::BotMcpEnabled,
                    Author::User(account.id),
                    json!({"bot": bot, "server": server}),
                ));
            }
        }
        for skill in &plugin.components.skills {
            if !working_skills.contains(skill) {
                working_skills.push(*skill);
                component_drafts.push(EventDraft::new(
                    EventKind::BotSkillEnabled,
                    Author::User(account.id),
                    json!({"bot": bot, "skill": skill}),
                ));
            }
        }
    }
    for skill in &explicit_enable_skills {
        if !working_skills.contains(skill) {
            working_skills.push(*skill);
            component_drafts.push(EventDraft::new(
                EventKind::BotSkillEnabled,
                Author::User(account.id),
                json!({"bot": bot, "skill": skill}),
            ));
        }
    }

    let mut needs_connection = Vec::new();
    for plugin in &resolved_enabled {
        let mut needs = false;
        for server in &plugin.components.servers {
            let sign_in_required = match prepared.oauth_clients.as_deref() {
                Some(oauth_clients) => {
                    if let Some(view) = catalog.mcp(*server) {
                        crate::mcp::anonymous_requires_sign_in(view, oauth_clients)
                    } else if let Some(brief) = new_metadata.servers.get(server) {
                        brief.auth_required
                            || brief.url.as_deref().is_some_and(|url| {
                                oauth_clients.iter().any(|client| client.matches(url))
                            })
                    } else {
                        false
                    }
                }
                // Without the Deployment snapshot the server cannot be proven
                // anonymous; fail closed so a read failure never suppresses a
                // sign-in prompt.
                None => true,
            };
            if !sign_in_required {
                continue;
            }
            let personal = context
                .secrets
                .provider_keys
                .has_mcp_credential(*server, Some(account.id))
                .await
                .map_err(|_| ApiError::internal("cannot read the MCP credential"))?;
            let space = context
                .secrets
                .provider_keys
                .has_mcp_credential(*server, None)
                .await
                .map_err(|_| ApiError::internal("cannot read the MCP credential"))?;
            if !personal && !space {
                needs = true;
            }
        }
        if needs {
            push_unique(&mut needs_connection, plugin.name.clone());
        }
    }

    let mut enabled_skill_result = Vec::new();
    for plugin in &resolved_enabled {
        for skill in &plugin.components.skills {
            if let Some(name) = skill_name(&catalog, &new_metadata, *skill) {
                push_unique(&mut enabled_skill_result, name.to_owned());
            }
        }
    }
    for skill in &explicit_enable_skills {
        if let Some(name) = skill_name(&catalog, &new_metadata, *skill) {
            push_unique(&mut enabled_skill_result, name.to_owned());
        }
    }
    let mut disabled_skill_result = Vec::new();
    for plugin in &resolved_disabled {
        for skill in &plugin.components.skills {
            if let Some(name) = skill_name(&catalog, &new_metadata, *skill) {
                push_unique(&mut disabled_skill_result, name.to_owned());
            }
        }
    }
    for skill in &explicit_disable_skills {
        if let Some(name) = skill_name(&catalog, &new_metadata, *skill) {
            push_unique(&mut disabled_skill_result, name.to_owned());
        }
    }
    let result = json!({
        "installed_plugins": installed_plugins,
        "enabled_plugins": enabled_plugins,
        "enabled_skills": enabled_skill_result,
        "disabled_plugins": disabled_plugins,
        "disabled_skills": disabled_skill_result,
        "needs_connection": needs_connection,
    });
    Ok(AppliedCapabilities {
        install_drafts,
        component_drafts,
        secret_writes,
        result,
        installed_any: !installed_plugins.is_empty(),
        skills: working_skills,
        mcps: working_mcps,
    })
}

/// Returns one Skill's name from the locked library or a just-installed package.
fn skill_name<'a>(
    catalog: &'a Catalog,
    new_metadata: &'a NewMetadata,
    skill: Id,
) -> Option<&'a str> {
    catalog
        .skill(skill)
        .map(|view| view.name.as_str())
        .or_else(|| {
            new_metadata
                .skills
                .get(&skill)
                .map(|brief| brief.name.as_str())
        })
}

/// Pushes an identifier once, keeping first-seen order.
fn push_unique<T: PartialEq>(items: &mut Vec<T>, item: T) {
    if !items.contains(&item) {
        items.push(item);
    }
}

/// Returns whether one MCP server already has what it needs to be reached.
///
/// A server that needs no sign-in is connected; one that declares a sign-in or
/// has a configured OAuth client is connected once the Space or the acting
/// User holds a credential for it. When the Deployment snapshot could not be
/// read, an unproven server is reported unconnected unless a credential is
/// stored, so a failed read never claims a sign-in server is ready.
pub(super) async fn mcp_connected(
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

/// Returns the outcome a capability-bearing management call replays, when one
/// was already recorded.
pub(super) async fn replay_capability_action(
    context: &BotsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: &str,
) -> Result<Option<Value>, ApiError> {
    let Some(outcome) = replay_owned(context.core.store, command_id, fingerprint, account).await?
    else {
        return Ok(None);
    };
    Ok(Some(outcome.result))
}
