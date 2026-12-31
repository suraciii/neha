//! The Bot template import command: creates a new Bot from one `.neha-bot`
//! file in a single atomic append.
//!
//! The new Bot lands on the caller's named or offered Computer and the
//! Space's default Model. Its template guidelines become owner-scope Rules,
//! its skills become Bot-library Skills with their text stored in the File
//! store, and the selected recommended plugins enable their existing or newly
//! installed official components for it. A single append records the whole
//! creation, and nothing grants Allow Rules, Automation, Vault access, or
//! extra Computer access.

use std::collections::HashSet;

use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
use neha::record::{
    Author, EventDraft, EventKind, MemoryAdded, SkillAdded, SkillFile, SkillLibrary, SkillScript,
};
use neha::surface::{BotComputer, BotTemplateImport};
use neha::template::{BotTemplate, BotTemplateSkill, MAX_TEMPLATE_NAME_CHARS, TemplateSecretHit};
use neha_record::state::State;
use neha_record_sql::store::SecretWrite;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use neha_space_api::responses::BotTemplateImportResult;

use super::bot_template::{
    TemplateSource, read_template_file, read_template_link, refuse_hard_blocks, template_source,
};
use super::bots::{BotCreatePlan, BotCreatePlanInput, check_bot_create_fields, plan_bot_create};
use super::plugins::{OfficialInstall, install_official, read_official_install};
use super::{BotsEnv, Outcome, append_with_secrets, json_error, replay_owned};

/// One requested recommended plugin and the official package prepared for it.
struct SelectedPlugin {
    /// The recommended plugin's identifier.
    plugin_id: String,
    /// The built-in official package read before the import took its locks,
    /// when this caller could install it.
    prepared: Option<OfficialInstall>,
}

/// What the import decided to do for one selected plugin under its locks.
enum PluginAction {
    /// The Space already offers the package; enable its components for the Bot.
    Enable {
        /// The recommended plugin's identifier.
        plugin_id: String,
        /// The package's Space MCP servers.
        servers: Vec<Id>,
        /// The package's Space skills.
        skills: Vec<Id>,
    },
    /// Read the built-in official package before the locks; install it now.
    Install {
        /// The recommended plugin's identifier.
        plugin_id: String,
        /// The package read before the locks.
        prepared: Box<OfficialInstall>,
    },
    /// The package is absent, disabled, unknown, or not installable here.
    Skip {
        /// The recommended plugin's identifier.
        plugin_id: String,
    },
}

/// What one official package's components and drafts contribute to the import.
#[derive(Default)]
struct PlannedPlugins {
    /// The install drafts, in install order.
    drafts: Vec<EventDraft>,
    /// The credentials that leave atomically with removed servers.
    secret_writes: Vec<SecretWrite>,
    /// The plugins enabled for the new Bot, in selection order.
    enabled_plugins: Vec<String>,
    /// The plugins left out, in selection order.
    skipped_plugins: Vec<String>,
    /// What each enabled plugin contributes to the new Bot.
    enabled_components: Vec<(Vec<Id>, Vec<Id>)>,
    /// Whether any official package was installed.
    installed_any: bool,
}

/// The event drafts and answers one import assembles before its append.
struct ImportDrafts {
    /// The complete event list, in record order.
    drafts: Vec<EventDraft>,
    /// The credentials that leave atomically with removed servers.
    secret_writes: Vec<SecretWrite>,
    /// The answer the caller reads and the receipt records.
    public_result: Value,
    /// Whether any official package was installed.
    installed_any: bool,
}

/// Creates a new Bot from one stored `.neha-bot` template file or public
/// template link.
///
/// The template is read (or fetched under the Space's outbound access policy),
/// validated, and scanned before any lock; a hard-blocked credential refuses
/// the import by field path. A URL import uses the fetched canonical bytes
/// directly and stores no extra `bot-templates/` object. A selected plugin the
/// template does not recommend refuses it too. The rest of the work runs under
/// `roles`, `library`, `approvals`, and `computer_assignments` in the global
/// lock order, and every event — official package installs, the Computer and
/// Bot creation, owner guidelines, Bot skills, and component enablements —
/// lands in one append.
pub(super) async fn bot_template_import(
    context: &BotsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: BotTemplateImport,
) -> Result<Outcome, ApiError> {
    let BotTemplateImport {
        file,
        url,
        name,
        computer,
        plugins,
    } = arguments;
    let source = template_source(file, url)?;
    let template = match source {
        TemplateSource::File(file) => read_template_file(context, &file).await?.0,
        TemplateSource::Url(url) => read_template_link(context, &url).await?.0,
    };
    let scan = refuse_hard_blocks(&template)?;
    let name = match &name {
        Some(name) => check_import_name(name)?,
        None => template.name.trim().to_owned(),
    };
    let instructions = template
        .instructions
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned);
    let description = {
        let text = template.description.trim();
        (!text.is_empty()).then(|| text.to_owned())
    };
    let fields = check_bot_create_fields(&name, template.picture, instructions, description)?;
    let selected = selected_plugins(&plugins, &template)?;
    if let Some(outcome) = replay_import(context, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let prepared = match selected {
        Some(selected) => Some(prepare_plugins(context, account, selected).await?),
        None => None,
    };
    // The global lock order is `roles -> library -> approvals ->
    // computer_assignments`: an install takes the first three and a Bot create
    // takes the last two, so holding all four in this order serializes an
    // import with both. A retry of this same command may have finished while
    // this one waited, so ask again under the locks.
    let _roles = context.core.locks.roles().await;
    let _library = context.core.locks.library().await;
    let _decisions = context.core.locks.approvals().await;
    let _assignment = context.core.locks.computer_assignments().await;
    if let Some(outcome) = replay_import(context, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let actions = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        match prepared {
            Some(selected) => plan_plugin_actions(&state, selected),
            None => default_plugin_actions(&state, &template),
        }
    };
    let plan = plan_bot_create(
        context,
        account,
        BotCreatePlanInput {
            fields,
            computer: computer.map(BotComputer::Id),
            model: None,
            thinking: None,
        },
    )
    .await?;
    let effects = plan.effects.clone();
    let built = build_import(
        context, account, command_id, &template, scan.hits, actions, &plan,
    )
    .await;
    let built = match built {
        Ok(built) => built,
        Err(error) => {
            effects.rollback(context);
            return Err(error);
        }
    };
    let appended = match append_with_secrets(
        context.core.store,
        account.id,
        command_id,
        fingerprint.clone(),
        built.drafts,
        Some(built.public_result.clone()),
        built.secret_writes,
    )
    .await
    {
        Ok(appended) => appended,
        Err(error) => {
            effects.rollback(context);
            return Err(error);
        }
    };
    if appended.existing {
        effects.rollback(context);
        return replay_import(context, command_id, &fingerprint, account)
            .await?
            .ok_or_else(|| ApiError::internal("the recorded Bot template import vanished"));
    }
    if built.installed_any {
        context.plugins.mcp_tools.invalidate();
    }
    effects.note_assigned(context).await;
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: built.public_result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Checks the name an import overrides, using the template's name rules.
fn check_import_name(raw: &str) -> Result<String, ApiError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(ApiError::invalid_argument("a Bot needs a name"));
    }
    if name.chars().any(char::is_control) {
        return Err(ApiError::invalid_argument(
            "a Bot's name cannot carry control characters",
        ));
    }
    if name.chars().count() > MAX_TEMPLATE_NAME_CHARS {
        return Err(ApiError::invalid_argument(format!(
            "a Bot's name holds at most {MAX_TEMPLATE_NAME_CHARS} characters"
        )));
    }
    Ok(name.to_owned())
}

/// Returns the explicitly requested recommended plugins, or `None` for the
/// default selection of every recommended plugin the Space already offers.
///
/// An explicit empty list selects no plugin: a person who unchecked every
/// plugin keeps the import from enabling any.
fn selected_plugins(
    plugins: &Option<Vec<String>>,
    template: &BotTemplate,
) -> Result<Option<Vec<String>>, ApiError> {
    let Some(requested) = plugins else {
        return Ok(None);
    };
    let mut selected: Vec<String> = Vec::new();
    for requested in requested {
        let plugin_id = requested.trim();
        if !template
            .recommended_plugins
            .iter()
            .any(|recommended| recommended.plugin_id.trim() == plugin_id)
        {
            return Err(ApiError::invalid_argument(format!(
                "the template does not recommend the plugin `{plugin_id}`"
            )));
        }
        if !selected.iter().any(|chosen| chosen == plugin_id) {
            selected.push(plugin_id.to_owned());
        }
    }
    Ok(Some(selected))
}

/// Reads each selected built-in official package before the import locks.
///
/// Only an Admin can install a package, and only a package the built-in
/// official directory offers. A package that cannot be read from that
/// directory — a disabled directory, a hidden name, or an Admin role that
/// ended — is left without a prepared install: the locked section then enables
/// the package if the Space already offers it and reports it skipped otherwise.
async fn prepare_plugins(
    context: &BotsEnv<'_>,
    account: &Account,
    selected: Vec<String>,
) -> Result<Vec<SelectedPlugin>, ApiError> {
    let mut prepared = Vec::with_capacity(selected.len());
    for plugin_id in selected {
        let package = if account.is_admin && neha::builtin_plugins::find(&plugin_id).is_some() {
            match read_official_install(&context.plugins_env(), account, &plugin_id).await {
                Ok(install) => Some(install),
                Err(error)
                    if matches!(
                        error.code(),
                        neha::error::ErrorCode::InvalidArgument
                            | neha::error::ErrorCode::NotFound
                            | neha::error::ErrorCode::Forbidden
                            | neha::error::ErrorCode::McpDomainNotAllowed
                    ) =>
                {
                    None
                }
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        prepared.push(SelectedPlugin {
            plugin_id,
            prepared: package,
        });
    }
    Ok(prepared)
}

/// Decides what each explicitly selected plugin does against the locked state.
fn plan_plugin_actions(state: &State, selected: Vec<SelectedPlugin>) -> Vec<PluginAction> {
    let mut actions = Vec::with_capacity(selected.len());
    for SelectedPlugin {
        plugin_id,
        prepared,
    } in selected
    {
        let installed = state
            .plugins
            .iter()
            .find(|view| view.name == plugin_id)
            .cloned();
        match (installed, prepared) {
            (Some(view), _) if view.enabled => actions.push(PluginAction::Enable {
                plugin_id,
                servers: view.servers,
                skills: view.skills,
            }),
            (Some(_), _) => actions.push(PluginAction::Skip { plugin_id }),
            (None, Some(prepared)) => actions.push(PluginAction::Install {
                plugin_id,
                prepared: Box::new(prepared),
            }),
            (None, None) => actions.push(PluginAction::Skip { plugin_id }),
        }
    }
    actions
}

/// Selects every recommended plugin the Space already offers and enables.
fn default_plugin_actions(state: &State, template: &BotTemplate) -> Vec<PluginAction> {
    template
        .recommended_plugins
        .iter()
        .filter_map(|recommended| {
            let plugin_id = recommended.plugin_id.trim();
            let view = state
                .plugins
                .iter()
                .find(|view| view.name == plugin_id && view.enabled)?;
            Some(PluginAction::Enable {
                plugin_id: plugin_id.to_owned(),
                servers: view.servers.clone(),
                skills: view.skills.clone(),
            })
        })
        .collect()
}

/// Applies the planned plugin actions under the import's locks.
///
/// Installs publish their package bytes and return the drafts the import folds
/// into its single append; an install that lost its Admin role while the
/// import waited is reported skipped instead of failing the whole creation.
async fn apply_plugin_actions(
    context: &BotsEnv<'_>,
    account: &Account,
    actions: Vec<PluginAction>,
) -> Result<PlannedPlugins, ApiError> {
    let mut planned = PlannedPlugins::default();
    for action in actions {
        match action {
            PluginAction::Enable {
                plugin_id,
                servers,
                skills,
            } => {
                planned.enabled_plugins.push(plugin_id);
                planned.enabled_components.push((servers, skills));
            }
            PluginAction::Skip { plugin_id } => {
                planned.skipped_plugins.push(plugin_id);
            }
            PluginAction::Install {
                plugin_id,
                prepared,
            } => match install_official(&context.plugins_env(), account, &prepared).await {
                Ok(installed) => {
                    planned.installed_any = true;
                    planned.drafts.extend(installed.drafts);
                    planned.secret_writes.extend(installed.secret_writes);
                    planned.enabled_plugins.push(plugin_id);
                    planned
                        .enabled_components
                        .push((installed.servers, installed.skills));
                }
                Err(error)
                    if matches!(
                        error.code(),
                        neha::error::ErrorCode::Forbidden
                            | neha::error::ErrorCode::McpDomainNotAllowed
                    ) =>
                {
                    planned.skipped_plugins.push(plugin_id);
                }
                Err(error) => return Err(error),
            },
        }
    }
    Ok(planned)
}

/// Assembles every draft and the two answers one import appends.
#[allow(clippy::too_many_arguments)]
async fn build_import(
    context: &BotsEnv<'_>,
    account: &Account,
    command_id: Id,
    template: &BotTemplate,
    warnings: Vec<TemplateSecretHit>,
    actions: Vec<PluginAction>,
    plan: &BotCreatePlan,
) -> Result<ImportDrafts, ApiError> {
    let plugins = apply_plugin_actions(context, account, actions).await?;
    let mut drafts = plugins.drafts;
    for draft in &plan.drafts {
        let mut draft = draft.clone();
        if draft.kind == EventKind::BotCreated && !template.starter_prompts.is_empty() {
            draft.data["starter_prompts"] = serde_json::json!(template.starter_prompts);
        }
        drafts.push(draft);
    }
    for guideline in &template.guidelines {
        drafts.push(guideline_draft(
            account.id, command_id, plan.bot, guideline,
        )?);
    }
    let mut template_skills = Vec::with_capacity(template.skills.len());
    for skill in &template.skills {
        let skill_id = Id::new();
        drafts.push(template_skill_draft(context, account.id, plan.bot, skill_id, skill).await?);
        template_skills.push(skill_id);
    }
    for skill in &template_skills {
        drafts.push(EventDraft::new(
            EventKind::BotSkillEnabled,
            Author::User(account.id),
            json!({"bot": plan.bot, "skill": skill}),
        ));
    }
    extend_plugin_enables(
        &mut drafts,
        account.id,
        plan.bot,
        &template_skills,
        plugins.enabled_components,
    );
    let result = BotTemplateImportResult {
        bot: plan.bot,
        chat: plan.chat,
        computer: plan.computer,
        name: plan.name.clone(),
        warnings,
        enabled_plugins: plugins.enabled_plugins,
        skipped_plugins: plugins.skipped_plugins,
    };
    let public_result = serde_json::to_value(&result).map_err(json_error)?;
    Ok(ImportDrafts {
        drafts,
        secret_writes: plugins.secret_writes,
        public_result,
        installed_any: plugins.installed_any,
    })
}

/// Builds one owner Rule memory draft from a template guideline.
fn guideline_draft(
    account: Id,
    command_id: Id,
    bot: Id,
    guideline: &str,
) -> Result<EventDraft, ApiError> {
    let entry = MemoryAdded {
        memory: Id::new(),
        bot,
        kind: MemoryKind::Rule,
        scope: MemoryScope::Owner,
        scope_id: None,
        author: account,
        author_bot: false,
        acting: account,
        source: command_id,
        source_kind: MemorySourceKind::Command,
        text: guideline.trim().to_owned(),
        replaces: Vec::new(),
    };
    entry
        .validate()
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    let data = serde_json::to_value(&entry).map_err(json_error)?;
    Ok(EventDraft::new(EventKind::MemoryAdded, Author::Bot(bot), data).acting(account))
}

/// Stores one template skill's files and builds its Bot-library addition.
async fn template_skill_draft(
    context: &BotsEnv<'_>,
    account: Id,
    bot: Id,
    skill_id: Id,
    skill: &BotTemplateSkill,
) -> Result<EventDraft, ApiError> {
    let mut scripts = Vec::with_capacity(skill.scripts.len());
    for script in &skill.scripts {
        let sha256 = context
            .files
            .blobs
            .put_slice(script.content.as_bytes())
            .await?;
        scripts.push(SkillScript {
            name: script.name.clone(),
            sha256,
            external_read: false,
            always_ask: false,
            read_only: false,
            outgoing_draft: None,
        });
    }
    let mut references = Vec::with_capacity(skill.references.len());
    for reference in &skill.references {
        let sha256 = context
            .files
            .blobs
            .put_slice(reference.content.as_bytes())
            .await?;
        references.push(SkillFile {
            name: reference.name.clone(),
            sha256,
        });
    }
    let added = SkillAdded {
        skill: skill_id,
        library: SkillLibrary::Bot,
        bot: Some(bot),
        name: skill.name.clone(),
        description: skill.description.clone(),
        body: skill.body.clone(),
        scripts,
        references,
        assets: Vec::new(),
        plugin: None,
    };
    added
        .validate()
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    let data = serde_json::to_value(&added).map_err(json_error)?;
    let mut draft = EventDraft::new(EventKind::SkillAdded, Author::User(account), data);
    if !added.references.is_empty() {
        // Version 2 adds a skill's reference files; an older reader refuses
        // the event instead of dropping them.
        draft = draft.at_version(2);
    }
    Ok(draft)
}

/// Appends the component enablements of each selected plugin to its new Bot.
///
/// A component already enabled by an earlier event is named once.
fn extend_plugin_enables(
    drafts: &mut Vec<EventDraft>,
    account: Id,
    bot: Id,
    template_skills: &[Id],
    components: Vec<(Vec<Id>, Vec<Id>)>,
) {
    let mut servers = HashSet::new();
    let mut skills: HashSet<Id> = template_skills.iter().copied().collect();
    for (plugin_servers, plugin_skills) in components {
        for server in plugin_servers {
            if servers.insert(server) {
                drafts.push(EventDraft::new(
                    EventKind::BotMcpEnabled,
                    Author::User(account),
                    json!({"bot": bot, "server": server}),
                ));
            }
        }
        for skill in plugin_skills {
            if skills.insert(skill) {
                drafts.push(EventDraft::new(
                    EventKind::BotSkillEnabled,
                    Author::User(account),
                    json!({"bot": bot, "skill": skill}),
                ));
            }
        }
    }
}

/// Answers a retried import from its recorded result, hiding the internal
/// owner marker a receipt recorded before schema 78 carried. No new result
/// carries the marker: the receipt's `actor_id` authorizes the replay.
async fn replay_import(
    context: &BotsEnv<'_>,
    command_id: Id,
    fingerprint: &str,
    account: &Account,
) -> Result<Option<Outcome>, ApiError> {
    let Some(mut outcome) =
        replay_owned(context.core.store, command_id, fingerprint, account).await?
    else {
        return Ok(None);
    };
    if let Some(object) = outcome.result.as_object_mut() {
        object.remove("user");
    }
    Ok(Some(outcome))
}
