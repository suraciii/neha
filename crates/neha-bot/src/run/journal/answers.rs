//! The pure formatting and read-only answer helpers of one Run's journal.
//!
//! These functions build recorded Run shapes and the text a Model reads back:
//! queued Subagent Runs, approval and management summaries, and Subagent
//! catalogs and lists. They take state or a history snapshot by reference and
//! never lock, admit, append, or touch the command plane.

use std::collections::HashSet;

use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::{ApprovalMode, ApprovalScope, LocalExecutionPolicy, RuleEffect};
use neha::surface::BotComputer;
use neha::vault::{
    VaultKind, VaultSchema, VaultTemplate, check_card_public_patch, check_kind_usable, check_label,
    check_name, check_purpose, entry_variables, secret_variable,
};
use neha_loop::tools::{
    SpaceManagementApproval, SpaceManagementCall, SpaceManagementRisk,
    space_management_always_asks, space_management_lasting_policy, space_management_lasting_scope,
    space_management_risk, space_management_rule_may_cover,
};
use neha_loop::{Decision, RecordedCall as LoopCall};
use serde_json::json;

use neha_record::approval_text::{clip_summary, sanitize_text};
use neha_record::state::{BotView, ContainerKind, RuleView, RunView, State, StateAccess};
use neha_record::store::read::HistorySnapshot;

use crate::approval::{decisive_rule, rule_matches_at_for};

/// The identity and content of one queued Subagent Run.
pub struct QueuedSubagent {
    /// The child Run this call queues.
    pub run: Id,
    pub chat: Id,
    pub bot: Id,
    /// The parent Message the child answers.
    pub message: Id,
    pub session_time_zone: Option<String>,
    /// The UI locale the parent Run reads, inherited by the child.
    pub locale: Option<String>,
    pub subagent: Id,
    pub title: String,
    /// The Run that owns the child.
    pub parent: Id,
    /// The Schedule Automation this child inherits, when its parent came
    /// from one.
    pub origin_automation: Option<Id>,
    /// The prompt the child answers.
    pub input: String,
}

/// Builds the `RunQueued` record of one Subagent Run.
///
/// Spawning and continuing a Subagent queue the same Run shape; only the
/// Message it answers, its title, and the input differ between the two.
pub fn queued_subagent(parts: QueuedSubagent) -> neha::record::RunQueued {
    let QueuedSubagent {
        run,
        chat,
        bot,
        message,
        session_time_zone,
        locale,
        subagent,
        title,
        parent,
        origin_automation,
        input,
    } = parts;
    neha::record::RunQueued {
        run,
        chat,
        bot,
        command: run,
        message,
        settles_command: false,
        allow_silent: true,
        origin: neha::record::RunOrigin::Subagent,
        automation: None,
        origin_automation,
        quiet: false,
        automation_command: None,
        automation_interval: None,
        automation_generation: None,
        automation_scheduled_at: None,
        automation_manual: false,
        automation_instruction: None,
        session_time_zone,
        locale,
        subagent: Some(subagent),
        subagent_title: Some(title),
        subagent_parent: Some(parent),
        input: Some(input),
        external_taint: None,
    }
}

/// One credential request a Bot asks its User to save or replace.
pub struct CredentialRequest<'a> {
    /// The User whose Vault the request checks.
    pub acting: Id,
    /// The Bot asking for the credential.
    pub bot: Id,
    pub kind: VaultKind,
    pub name: &'a str,
    pub label: &'a str,
    pub purpose: &'a str,
    pub replace: bool,
    pub ephemeral_only: bool,
    pub template: Option<VaultTemplate>,
    pub schema: Option<&'a VaultSchema>,
    pub defaults: Option<&'a std::collections::BTreeMap<String, serde_json::Value>>,
}

/// Checks one credential request against the acting User's Vault.
///
/// It returns the entry the request replaces when the name is taken and the
/// request replaces it. The rules are the ones the projection enforces too:
/// a usable kind, the name and text bounds, and one pending request per name.
/// A taken name or a full Vault is not a refusal: the card is the User's chance
/// to reuse an entry or to save a one-off value, and `vault_submit` refuses only
/// a persistent save that would cross the entry limit. The refusal text is the
/// Model's own tool error.
pub fn plan_credential_request_with_pending(
    state: &State,
    pending_requests: &[neha_record::state::VaultRequestView],
    request: CredentialRequest<'_>,
) -> Result<Option<Id>, String> {
    let CredentialRequest {
        acting,
        bot,
        kind,
        name,
        label,
        purpose,
        replace,
        ephemeral_only,
        template,
        schema,
        defaults,
    } = request;
    check_kind_usable(kind).map_err(|error| error.to_string())?;
    check_name(name).map_err(|error| error.to_string())?;
    check_label(label).map_err(|error| error.to_string())?;
    check_purpose(purpose).map_err(|error| error.to_string())?;
    if ephemeral_only && replace {
        return Err("a one-off credential request cannot replace a saved entry".to_owned());
    }
    // A built-in template is its own schema; a custom one carries the schema
    // the caller declares. Neither names the other's fields.
    let (resolved_template, _schema, resolved) = match (template, schema) {
        (Some(VaultTemplate::Custom), Some(schema)) => (
            Some(VaultTemplate::Custom),
            Some(schema.clone()),
            Some(schema.clone()),
        ),
        (Some(VaultTemplate::Custom), None) => {
            return Err("a custom credential request names the fields it declares".to_owned());
        }
        (Some(_), Some(_)) => {
            return Err("a built-in credential template names its fields itself".to_owned());
        }
        (Some(template), None) => (Some(template), None, template.schema()),
        (None, Some(schema)) => (
            Some(VaultTemplate::Custom),
            Some(schema.clone()),
            Some(schema.clone()),
        ),
        (None, None) => (None, None, None),
    };
    // A name derives the variables its secrets arrive in: a name that would
    // shadow a reserved variable could never be delivered. Payment cards never
    // enter shell environments, so they skip variable derivation.
    if let Some(schema) = &resolved {
        schema.check().map_err(|error| error.to_string())?;
        if resolved_template.is_none_or(VaultTemplate::allows_shell_delivery) {
            entry_variables(name, Some(schema)).map_err(|error| error.to_string())?;
        }
    } else {
        secret_variable(name).map_err(|error| error.to_string())?;
    }
    if let Some(defaults) = defaults {
        let Some(schema) = &resolved else {
            return Err("a credential request without a schema names no defaults".to_owned());
        };
        if resolved_template == Some(VaultTemplate::Card) {
            check_card_public_patch(defaults).map_err(|error| error.to_string())?;
        }
        schema
            .check_partial_public(defaults)
            .map_err(|error| error.to_string())?;
    }
    if pending_requests.iter().any(|request| {
        request.acting == acting
            && request.pending()
            && request.name == name
            && state
                .runs
                .get(&request.run)
                .is_some_and(|run| run.status == neha::record::RunStatus::Waiting)
    }) {
        return Err(format!(
            "a credential request for \"{name}\" is already pending"
        ));
    }
    if ephemeral_only {
        // A one-off-only request lives only for this Run and never persists to
        // the Vault, so it does not collide with an existing persistent entry.
        return Ok(None);
    }
    // A name the User already holds is not a refusal: the card offers the
    // existing entry to authorize, or a one-off entry beside it, and a replace
    // asks the User to change it. Only a Bot that may already use the entry is
    // asked to say whether the User should replace it. A new name is never
    // refused for capacity here: the User still has to answer the card, and
    // only a persistent save can overflow the Vault.
    match state.vault_entry_named(acting, name) {
        Some(existing) if replace => Ok(Some(existing.entry)),
        Some(existing) if !existing.bots.allows(bot) => Ok(None),
        Some(_) => Err(format!(
            "the Vault already holds an entry named \"{name}\" that you may use; call \
             request_credential again with \"replace\": true if the User should replace it"
        )),
        None => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn plan_credential_request(
    state: &neha_record::state::ReplayState,
    acting: Id,
    bot: Id,
    kind: VaultKind,
    name: &str,
    label: &str,
    purpose: &str,
    replace: bool,
    ephemeral_only: bool,
    template: Option<VaultTemplate>,
    schema: Option<&VaultSchema>,
    defaults: Option<&std::collections::BTreeMap<String, serde_json::Value>>,
) -> Result<Option<Id>, String> {
    let pending: Vec<neha_record::state::VaultRequestView> = state
        .vault_requests_for(acting)
        .into_iter()
        .cloned()
        .collect();
    plan_credential_request_with_pending(
        state,
        &pending,
        CredentialRequest {
            acting,
            bot,
            kind,
            name,
            label,
            purpose,
            replace,
            ephemeral_only,
            template,
            schema,
            defaults,
        },
    )
}

/// A text a User reads on the approval card.
///
/// Control characters are escaped and the full command is never silently cut:
/// a very long summary says how many bytes it left out. The complete
/// arguments are in the event and in `RunShow`.
pub fn approval_summary(
    call: &LoopCall,
    cwd: Option<&str>,
    style: neha::folder::PathStyle,
) -> String {
    neha_record::approval_text::approval_summary(&call.tool, &call.arguments, cwd, style)
}

/// A text a User reads on the approval card, with any resolved application
/// context.
///
/// App tools name their real application and window; a permission guide card
/// shows its complete sentence. Calls without a context keep
/// [`approval_summary`]'s shape.
pub fn approval_summary_with(
    call: &LoopCall,
    cwd: Option<&str>,
    style: neha::folder::PathStyle,
    context: Option<&neha_record::approval_text::AppApprovalContext>,
) -> String {
    neha_record::approval_text::approval_summary_with(
        &call.tool,
        &call.arguments,
        cwd,
        style,
        context,
    )
}

/// Whether every Bot a management call names belongs to the acting User.
///
/// Returns whether every Bot one management call names belongs to the user.
///
/// A shared Bot is usable but not owned: its owner answers for it, so Auto
/// review and a routine member write must not judge it. Board claimants and
/// Task assignees are named Bots too.
pub fn named_bots_owned(
    state: &State,
    acting: Id,
    call: &neha_loop::tools::SpaceManagementCall,
) -> bool {
    call.named_bots()
        .into_iter()
        .all(|bot| state.owned_bot(bot, acting).is_some())
}

/// Returns whether a Computer runs its owner's Bots without asking.
///
/// This is the one authority for the execution boundary a management write
/// reads: the target must exist, belong to the acting User, be a Local
/// Computer, and have an Allow execution policy. A Hosted or SSH Computer, a
/// Local Computer on any other policy, and another User's machine all answer
/// false, so a write that only binds a Bot there still runs on its own gate.
#[must_use]
pub fn target_computer_executes_without_asking(state: &State, acting: Id, computer_id: Id) -> bool {
    let Some(computer) = state.computers.get(&computer_id) else {
        return false;
    };
    computer.owner == acting
        && computer.kind == "local"
        && state.effective_local_execution_policy(computer) == LocalExecutionPolicy::Allow
}

/// Returns whether a binding target already lets one Bot run without asking.
///
/// This is the execution boundary a Grant or Move reads for its target Bot:
/// an owned Local Computer set to Allow, or one set to Ask first that already
/// allowed this Bot (or all its owner's Bots). A new Bot has no such history.
fn binding_target_executes_without_asking(
    state: &State,
    acting: Id,
    computer_id: Id,
    bot_id: Option<Id>,
) -> bool {
    let Some(computer) = state.computers.get(&computer_id) else {
        return false;
    };
    if computer.owner != acting || computer.kind != "local" {
        return false;
    }
    match state.effective_local_execution_policy(computer) {
        LocalExecutionPolicy::Allow => true,
        LocalExecutionPolicy::AskFirst => {
            bot_id.is_some_and(|bot| state.first_use_allowed(bot, acting, computer_id))
        }
        _ => false,
    }
}

/// Returns the Local Computer the acting User owns, when one exists.
fn local_computer_id(state: &State, acting: Id) -> Option<Id> {
    state
        .computer_order
        .iter()
        .filter_map(|computer| state.computers.get(computer))
        .find(|view| view.owner == acting && view.kind == "local")
        .map(|view| view.id)
}

/// Returns the Space Computer the acting User's new Bot would join.
///
/// `bot_create` reuses an existing `space` Computer (which in a Local Space
/// may be the owner's paired Local Computer) and only creates a fresh Hosted
/// Computer when none exists. The approval boundary must inspect that real
/// target: a Local Space Computer set to Allow still needs its one
/// confirmation before a new Bot lands there.
fn space_computer_id(state: &State, acting: Id) -> Option<Id> {
    state
        .computer_order
        .iter()
        .filter_map(|computer| state.computers.get(computer))
        .find(|view| view.owner == acting && view.space)
        .map(|view| view.id)
}

/// Returns the concrete Computer a management call targets, when it names one.
fn management_target_computer(state: &State, acting: Id, call: &SpaceManagementCall) -> Option<Id> {
    match call {
        SpaceManagementCall::CreateBot(arguments) => match arguments.computer {
            Some(BotComputer::Local) => local_computer_id(state, acting),
            Some(BotComputer::Id(computer)) => Some(computer),
            Some(BotComputer::Hosted) => None,
            None => space_computer_id(state, acting),
        },
        SpaceManagementCall::GrantComputer(arguments)
        | SpaceManagementCall::UngrantComputer(arguments) => Some(arguments.computer),
        SpaceManagementCall::UpdateComputer(arguments) => Some(arguments.computer),
        SpaceManagementCall::MoveBot(arguments) => Some(arguments.computer),
        _ => None,
    }
}

/// Returns whether every Computer a management call names belongs to the
/// acting User. A call that names no Computer answers true.
fn named_computers_owned(state: &State, acting: Id, call: &SpaceManagementCall) -> bool {
    let named = match call {
        SpaceManagementCall::CreateBot(arguments) => match arguments.computer {
            Some(BotComputer::Id(computer)) => Some(computer),
            _ => None,
        },
        SpaceManagementCall::GrantComputer(arguments)
        | SpaceManagementCall::UngrantComputer(arguments) => Some(arguments.computer),
        SpaceManagementCall::UpdateComputer(arguments) => Some(arguments.computer),
        SpaceManagementCall::MoveBot(arguments) => Some(arguments.computer),
        _ => None,
    };
    named.is_none_or(|computer| {
        state
            .computers
            .get(&computer)
            .is_some_and(|view| view.owner == acting)
    })
}

/// Returns whether any Computer this Bot may act on already runs it without
/// asking.
///
/// Its Home Computer and every Computer granted to it count. A grant for a
/// Computer whose Local policy is Allow, or whose Ask-first policy already
/// allowed this Bot (or all its owner's Bots), is the same execution boundary
/// a separate instruction write must preview.
fn bot_computers_execute_without_asking(state: &State, acting: Id, bot: &BotView) -> bool {
    std::iter::once(bot.computer)
        .chain(state.granted_computers(bot.id))
        .any(|computer| {
            binding_target_executes_without_asking(state, acting, computer, Some(bot.id))
        })
}

/// Returns whether this call sets the initial instructions of a Bot this Run
/// created empty and has not yet had its instructions written or cleared.
///
/// The Bot must belong to the acting User, must have been created without
/// instructions in this Run, and must not already carry instructions or have
/// had them set or cleared by an earlier successful call in this Run. A clear
/// that the User approved does not re-open the initial-setting shortcut:
/// clearing instructions is never an initial setting, and a later set is a
/// rewrite of an existing Bot. The Bot must also not already run without
/// asking on its Home Computer or on any Computer granted to it.
#[must_use]
pub fn new_bot_initial_instructions(
    state: &State,
    acting: Id,
    created_bots: &HashSet<Id>,
    run: &RunView,
    call: &SpaceManagementCall,
) -> bool {
    let SpaceManagementCall::UpdateBot(arguments) = call else {
        return false;
    };
    arguments.instructions.is_some()
        && !arguments.clear_instructions
        && created_bots.contains(&arguments.bot)
        && created_bot_without_instructions_in_run(run, arguments.bot)
        && !instruction_written_in_run(run, arguments.bot)
        && state.owned_bot(arguments.bot, acting).is_some_and(|bot| {
            bot.instructions.is_none() && !bot_computers_execute_without_asking(state, acting, bot)
        })
}

/// Returns whether one recorded successful action can establish Bot state.
fn is_succeeded_space_action(action: &neha_record::state::ActionView, tool: &str) -> bool {
    action.finished
        && action.status == neha::record::ActionStatus::Succeeded
        && action.server.is_none()
        && action.tool == tool
}

/// Returns whether a successful `space_create_bot` action carried initial
/// instructions, reading both the recorded arguments and the returned Bot.
fn create_action_had_instructions(action: &neha_record::state::ActionView) -> bool {
    let from_arguments = action
        .arguments
        .get("instructions")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|text| !text.is_empty());
    let from_output = serde_json::from_str::<serde_json::Value>(&action.output)
        .ok()
        .and_then(|value| value.get("bot").cloned())
        .and_then(|bot| bot.get("instructions").cloned())
        .and_then(|instructions| instructions.as_str().map(str::to_owned))
        .is_some_and(|text| !text.is_empty());
    from_arguments || from_output
}

/// Returns whether this Run successfully created `bot` with no instructions.
fn created_bot_without_instructions_in_run(run: &RunView, bot: Id) -> bool {
    let mut created = false;
    for action in &run.actions {
        if !is_succeeded_space_action(action, neha_loop::tools::SPACE_CREATE_BOT)
            || action.truncated
            || created_bot_from_output(&action.output) != Some(bot)
        {
            continue;
        }
        if create_action_had_instructions(action) {
            return false;
        }
        created = true;
    }
    created
}

/// Returns whether this Run already wrote or cleared `bot`'s instructions.
fn instruction_written_in_run(run: &RunView, bot: Id) -> bool {
    run.actions.iter().any(|action| {
        is_succeeded_space_action(action, neha_loop::tools::SPACE_UPDATE_BOT)
            && action
                .arguments
                .get("bot")
                .and_then(serde_json::Value::as_str)
                .and_then(|id| id.parse::<Id>().ok())
                == Some(bot)
            && (action.arguments.get("clear_instructions") == Some(&serde_json::Value::Bool(true))
                || action
                    .arguments
                    .get("instructions")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|text| !text.is_empty()))
    })
}

/// One Space management call as its approval gate reads it.
pub struct ManagementReview<'a> {
    /// The projected Space state the call is judged against.
    pub state: &'a State,
    /// The acting User.
    pub acting: Id,
    /// The Run that records the call.
    pub run: &'a RunView,
    /// The Bot whose management call this is.
    pub bot: &'a BotView,
    /// The Model call being approved.
    pub call: &'a LoopCall,
    /// The typed management call the arguments name.
    pub management: &'a SpaceManagementCall,
    /// The Bots this Run created through successful `space_create_bot` calls.
    pub created_bots: &'a HashSet<Id>,
    /// Whether the Run already read content from outside the Space's own machines.
    pub external_taint: bool,
    /// The Run's working directory, when it has one.
    pub cwd: Option<&'a str>,
    /// How the target Local Computer can receive an update, when known.
    ///
    /// Only `OneClick` targets may run unasked under `Auto` or offer the
    /// lasting `ComputerUpdate` policy scope.
    pub target_update_capability: Option<neha::computer::ComputerUpdateCapability>,
}

/// Builds the contextual approval facts of one Space management call.
pub fn management_approval(
    review: &ManagementReview<'_>,
    attended: bool,
    private_chat: bool,
) -> SpaceManagementApproval {
    let state = review.state;
    let acting = review.acting;
    let call = review.management;
    let created_bots = review.created_bots;
    let run = review.run;
    let external_taint = review.external_taint;
    let target = management_target_computer(state, acting, call);
    let target_executes_without_asking = target.is_some_and(|computer| match call {
        SpaceManagementCall::GrantComputer(arguments) => {
            binding_target_executes_without_asking(state, acting, computer, Some(arguments.bot))
        }
        SpaceManagementCall::MoveBot(arguments) => {
            binding_target_executes_without_asking(state, acting, computer, Some(arguments.bot))
        }
        _ => target_computer_executes_without_asking(state, acting, computer),
    });
    let mut approval = SpaceManagementApproval {
        attended,
        private_chat,
        external_taint,
        all_named_bots_owned: named_bots_owned(state, acting, call),
        all_named_computers_owned: named_computers_owned(state, acting, call),
        target_executes_without_asking,
        target_updates_automatically: target.is_some_and(|computer| {
            review.target_update_capability
                == Some(neha::computer::ComputerUpdateCapability::OneClick)
                && target_updates_automatically(state, computer)
        }),
        new_bot_initial_instructions: new_bot_initial_instructions(
            state,
            acting,
            created_bots,
            run,
            call,
        ),
        capability_change_requires_confirmation: false,
    };
    approval.capability_change_requires_confirmation =
        capability_change_requires_confirmation(state, acting, call, &approval);
    approval
}

/// Finds one installed Plugin by identifier or name.
fn plugin_by_entry<'a>(
    state: &'a State,
    entry: &str,
) -> Option<&'a neha_record::state::PluginView> {
    if let Ok(id) = entry.parse::<Id>()
        && let Some(view) = state.plugins.iter().find(|view| view.plugin == id)
    {
        return Some(view);
    }
    state.plugins.iter().find(|view| view.name == entry)
}

/// Finds one Space Skill by identifier or name.
fn space_skill_by_entry<'a>(
    state: &'a State,
    entry: &str,
) -> Option<&'a neha_record::state::SkillView> {
    if let Ok(id) = entry.parse::<Id>()
        && let Some(skill) = state.skill(id)
        && skill.library == neha::record::SkillLibrary::Space
    {
        return Some(skill);
    }
    state
        .skills
        .iter()
        .find(|skill| skill.library == neha::record::SkillLibrary::Space && skill.name == entry)
}

/// Returns whether a Bot's Plugin or Skill request needs one non-persistable
/// confirmation card.
///
/// A new Bot binding only already-installed, enabled, no-script, no-MCP
/// components in a clean attended private Chat whose target still asks needs
/// no extra card. Installing an official Plugin, enabling a component that
/// carries an MCP server or script, any request outside that Chat, and every
/// Bot update that changes capabilities need one. The acting User's Admin role
/// decides whether an uninstalled built-in package could be installed; a
/// non-Admin's request is refused when the call runs.
fn capability_change_requires_confirmation(
    state: &State,
    acting: Id,
    call: &SpaceManagementCall,
    approval: &SpaceManagementApproval,
) -> bool {
    match call {
        SpaceManagementCall::CreateBot(arguments)
            if !arguments.plugins.is_empty() || !arguments.skills.is_empty() =>
        {
            if !approval.clean_attended_private_chat() || approval.target_executes_without_asking {
                return true;
            }
            let admin = state.users.get(&acting).is_some_and(|user| user.is_admin());
            let plugin_risky =
                arguments
                    .plugins
                    .iter()
                    .any(|entry| match plugin_by_entry(state, entry) {
                        Some(view) => {
                            if !view.enabled {
                                return false;
                            }
                            !view.servers.is_empty()
                                || view.skills.iter().any(|skill| {
                                    state
                                        .skill(*skill)
                                        .is_some_and(|skill| !skill.scripts.is_empty())
                                })
                        }
                        None => admin && neha::builtin_plugins::find(entry).is_some(),
                    });
            let skill_risky = arguments.skills.iter().any(|entry| {
                space_skill_by_entry(state, entry).is_some_and(|skill| {
                    state.plugin_offers(skill.plugin) && !skill.scripts.is_empty()
                })
            });
            plugin_risky || skill_risky
        }
        SpaceManagementCall::UpdateBot(arguments)
            if !arguments.enable_plugins.is_empty()
                || !arguments.disable_plugins.is_empty()
                || !arguments.enable_skills.is_empty()
                || !arguments.disable_skills.is_empty() =>
        {
            true
        }
        _ => false,
    }
}

/// Returns whether a Local Computer is set to update automatically, the
/// owner's standing consent for the Space to update it unasked.
fn target_updates_automatically(state: &State, computer: Id) -> bool {
    state.computers.get(&computer).is_some_and(|view| {
        view.kind == "local" && view.update_policy == Some(neha::record::ComputerUpdatePolicy::Auto)
    })
}

/// What one Space management approval gate decided.
#[derive(Clone, Debug, PartialEq)]
pub enum ManagementGate {
    /// The write runs without a card.
    Allow,
    /// The write waits on a card with the decisions this gate made.
    Ask(ManagementCard),
}

/// The properties of the card a management gate decided to raise.
#[derive(Clone, Debug, PartialEq)]
pub struct ManagementCard {
    /// The lasting scope the card may offer, when any.
    pub lasting_scope: Option<ApprovalScope>,
    /// The Ask rule that forced the card, when one did.
    pub rule: Option<Id>,
    /// Whether Auto review may judge the write.
    pub reviewable: bool,
    /// The acting User's approval mode when the call was classified.
    pub approval_mode: ApprovalMode,
}

/// Decides whether one Space management write runs or waits on a card.
///
/// This is the pure decision the Run records: it reads Hot state and the
/// side-effect-free classification helpers, never locks, appends, or touches a
/// clock. `review.created_bots` is the Run's own set of Bots its successful
/// `space_create_bot` calls returned.
pub fn management_gate(review: &ManagementReview<'_>) -> ManagementGate {
    let state = review.state;
    let acting = review.acting;
    let run = review.run;
    let bot = review.bot;
    let call = review.call;
    let management = review.management;
    let external_taint = review.external_taint;
    let cwd = review.cwd;
    let attended = state.attended_for_management(run);
    let private_chat = StateAccess::container_kind(state, run.chat) == Some(ContainerKind::Chat);
    let may_skip = super::approval::minimal_prompts_may_skip_with_taint(state, run, external_taint);
    let approval = management_approval(review, attended, private_chat);
    let risk = space_management_risk(management, approval);
    let always_asks = space_management_always_asks(management, approval);
    let rules_may_cover = space_management_rule_may_cover(management, approval);
    let matching: Vec<RuleView> = if always_asks {
        Vec::new()
    } else {
        state
            .rules_of(bot.id)
            .into_iter()
            .filter(|rule| rule.user == acting && rule.tool == call.tool)
            .filter(|rule| rule_matches_at_for(rule, call, cwd, None, PathStyle::Posix))
            .filter(|rule| rules_may_cover || rule.effect == RuleEffect::Ask)
            .cloned()
            .collect()
    };
    let decision = decisive_rule(&matching);
    let decided_allow = decision == Some(Decision::Allow);
    let approval_mode = state.approval_mode(acting);
    // A routine write runs by itself only in the private Chat where a person
    // chose it. In a Group or on the Board every management write raises its
    // card; a lasting Allow rule the User wrote still answers later cards. A
    // Run that read external content never runs a management write silently.
    let runs = matches!(risk, SpaceManagementRisk::Allow)
        && private_chat
        && !external_taint
        && decision != Some(Decision::Wait);
    // Minimal prompts skips routine organization, never a boundary action or
    // an Ask rule the User wrote, and never yields because of external taint
    // in the owner's watched solo conversation.
    let never_ask = attended
        && private_chat
        && may_skip
        && !always_asks
        && approval_mode == ApprovalMode::NeverAsk
        && decision != Some(Decision::Wait);
    if runs || never_ask || (attended && !always_asks && decided_allow && !external_taint) {
        return ManagementGate::Allow;
    }
    // A boundary card offers no lasting rule. A Computer update is a boundary
    // no rule covers, yet its card in the owner's watched, clean private Chat
    // still offers the one standing answer it exists to collect: the owner's
    // "update this Computer automatically", which sets a policy instead of a
    // rule. A shared container answers once.
    let lasting_policy = space_management_lasting_policy(management)
        && private_chat
        && (!matches!(management, SpaceManagementCall::UpdateComputer(_))
            || review.target_update_capability
                == Some(neha::computer::ComputerUpdateCapability::OneClick));
    let lasting_scope = if !attended || external_taint || (always_asks && !lasting_policy) {
        None
    } else {
        space_management_lasting_scope(management)
    };
    let ask_rule = matching
        .iter()
        .find(|rule| rule.effect == RuleEffect::Ask)
        .map(|rule| rule.rule);
    let reviewable = (!attended || external_taint)
        && !always_asks
        && ask_rule.is_none()
        && management_reviewable(state, acting, management);
    ManagementGate::Ask(ManagementCard {
        lasting_scope,
        rule: ask_rule,
        reviewable,
        approval_mode,
    })
}

/// Returns whether an Auto review that allowed a management write is stale.
///
/// The review runs outside the state lock, so the record is read again before
/// its answer is accepted. A changed approval mode, an explicit Ask rule, or a
/// management boundary that no longer raises the same reviewable card (for
/// example a target Local Computer switched to Allow while review was in
/// flight, or the call became a hard boundary) sends the write back to the
/// User. The fresh gate is computed from the latest State by the same pure
/// helpers the first decision used.
pub fn management_review_stale(review: &ManagementReview<'_>, approval_mode: ApprovalMode) -> bool {
    let state = review.state;
    let acting = review.acting;
    let run = review.run;
    let bot = review.bot;
    let call = review.call;
    let management = review.management;
    if state.approval_mode(acting) != approval_mode {
        return true;
    }
    if state
        .rules_of(bot.id)
        .iter()
        .any(|rule| rule.user == acting && rule.tool == call.tool && rule.effect == RuleEffect::Ask)
    {
        return true;
    }
    let attended = state.attended_for_management(run);
    let private_chat = StateAccess::container_kind(state, run.chat) == Some(ContainerKind::Chat);
    let approval = management_approval(review, attended, private_chat);
    if space_management_always_asks(management, approval) {
        return true;
    }
    !matches!(
        management_gate(review),
        ManagementGate::Ask(card) if card.reviewable
    )
}

/// The fresh card values a stale Auto review falls back to.
#[derive(Clone, Debug, PartialEq)]
pub struct ManagementReviewFallback {
    /// The summary recomputed from the latest State.
    pub summary: String,
    /// The fresh Ask rule that forces the card, when one does.
    pub rule: Option<Id>,
    /// The fresh lasting scope the card may offer, when any.
    pub lasting_scope: Option<ApprovalScope>,
}

/// Returns refreshed card facts when an Auto allowance went stale.
///
/// The review runs without the State lock, so a State change while it is in
/// flight can alter the summary, the matching Ask rule, or the scope the card
/// may offer. Recompute all three from the latest State before falling back to
/// the human card instead of reusing the pre-review text. A fresh gate that
/// would run without a card keeps the fallback card one-shot: no Ask rule and
/// no lasting answer are carried over from the stale plan.
pub fn management_review_fallback(
    review: &ManagementReview<'_>,
    approval_mode: ApprovalMode,
    ssh_create: Option<&crate::run::ssh_plan::SshCreatePlan>,
) -> Option<ManagementReviewFallback> {
    if !management_review_stale(review, approval_mode) {
        return None;
    }
    let (rule, lasting_scope) = match management_gate(review) {
        ManagementGate::Ask(card) => (card.rule, card.lasting_scope),
        ManagementGate::Allow => (None, None),
    };
    Some(ManagementReviewFallback {
        summary: space_management_summary(
            review.state,
            review.acting,
            review.management,
            ssh_create,
        ),
        rule,
        lasting_scope,
    })
}

/// Returns the Bots one Run created through its successful `space_create_bot`
/// calls.
///
/// The set is rebuilt from the recorded Actions, so a resumed Run reaches the
/// same answer without a new event or a clock read.
#[must_use]
pub fn created_bots_in_run(run: &RunView) -> HashSet<Id> {
    run.actions
        .iter()
        .filter(|action| action.finished)
        .filter(|action| action.status == neha::record::ActionStatus::Succeeded)
        .filter(|action| {
            action.server.is_none()
                && !action.truncated
                && action.tool == neha_loop::tools::SPACE_CREATE_BOT
        })
        .filter_map(|action| created_bot_from_output(&action.output))
        .collect()
}

/// Returns the Bot identifier in one successful `space_create_bot` answer.
///
/// The command answers with the full Bot view under `bot`; an older answer
/// and the approval record's own example may carry the identifier directly.
pub fn created_bot_from_output(output: &str) -> Option<Id> {
    let value: serde_json::Value = serde_json::from_str(output).ok()?;
    let bot = value.get("bot")?;
    let id = match bot {
        serde_json::Value::String(text) => text.as_str(),
        serde_json::Value::Object(_) => bot.get("id")?.as_str()?,
        _ => return None,
    };
    id.parse().ok()
}

/// The most characters of a new Bot's instructions an approval summary keeps.
const MAX_INSTRUCTION_PREVIEW_CHARS: usize = 240;

/// Returns a bounded, control-escaped preview of a new Bot's instructions.
fn instruction_preview(text: &str) -> String {
    let clean = sanitize_text(text);
    if clean.chars().count() <= MAX_INSTRUCTION_PREVIEW_CHARS {
        return clean;
    }
    let head: String = clean.chars().take(MAX_INSTRUCTION_PREVIEW_CHARS).collect();
    format!("{head}…")
}

/// Returns whether Auto review may judge one management write.
///
/// Creating a Group with people or as public, or widening a Bot's access,
/// changes who can reach what; those stay with the User even unattended.
pub fn management_reviewable(
    state: &State,
    acting: Id,
    call: &neha_loop::tools::SpaceManagementCall,
) -> bool {
    if let neha_loop::tools::SpaceManagementCall::CreateGroup(arguments) = call
        && (!arguments.users.is_empty() || arguments.public)
    {
        return false;
    }
    // A member change on a Bot someone else owns is theirs to answer.
    named_bots_owned(state, acting, call)
}

/// Names one Plugin enablement as the card shows it, distinguishing an
/// official package the call would install.
fn plugin_enable_label(state: &State, entry: &str) -> String {
    match plugin_by_entry(state, entry) {
        Some(view) => format!("enable plugin: {}", sanitize_text(&view.name)),
        None if neha::builtin_plugins::find(entry).is_some() => {
            format!("install official plugin: {}", sanitize_text(entry))
        }
        None => format!("enable plugin: {}", sanitize_text(entry)),
    }
}

/// Names one Plugin disablement as the card shows it.
fn plugin_disable_label(state: &State, entry: &str) -> String {
    let name = plugin_by_entry(state, entry)
        .map(|view| view.name.clone())
        .unwrap_or_else(|| entry.to_owned());
    format!("disable plugin: {}", sanitize_text(&name))
}

/// Names one Skill enablement or disablement as the card shows it.
fn skill_change_label(state: &State, entry: &str, verb: &str) -> String {
    let resolved = entry
        .parse::<Id>()
        .ok()
        .and_then(|id| state.skill(id))
        .map(|skill| skill.name.clone())
        .or_else(|| {
            state
                .skills
                .iter()
                .find(|skill| {
                    skill.library == neha::record::SkillLibrary::Space && skill.name == entry
                })
                .map(|skill| skill.name.clone())
        });
    format!(
        "{verb} skill: {}",
        sanitize_text(resolved.as_deref().unwrap_or(entry))
    )
}

/// The user-facing summary of one Space management Approval.
///
/// A Grant change names every principal and role the User is about to grant or
/// revoke, so one Allow once can be checked against what it will do. Lists are
/// clipped by [`clip_summary`] rather than shortened silently.
pub fn space_management_summary(
    state: &State,
    acting: Id,
    call: &neha_loop::tools::SpaceManagementCall,
    ssh_create: Option<&crate::run::ssh_plan::SshCreatePlan>,
) -> String {
    use neha::record::{GroupMemberRef, GroupPrincipal, GroupRole};
    use neha_loop::tools::SpaceManagementCall as Management;

    let user = |id| crate::run::naming::user_name(state, id);
    let bot = |id| crate::run::naming::visible_bot_name(state, acting, id);
    let principal =
        |principal: GroupPrincipal| crate::run::naming::principal_label(state, acting, principal);
    let role = |role: GroupRole| match role {
        GroupRole::Read => "read",
        GroupRole::Post => "post",
        GroupRole::Manage => "manage",
    };
    let member = |member: GroupMemberRef| match member {
        GroupMemberRef::User { id } => format!("User {:?}", user(id)),
        GroupMemberRef::Bot { id } => format!("Bot {:?}", bot(id)),
    };
    let subscription = |subscription: neha::record::GroupBotSubscription| match subscription {
        neha::record::GroupBotSubscription::Mentions => "mentions",
        neha::record::GroupBotSubscription::NewThreads => "new threads",
    };
    let (named, secondary) = crate::run::naming::summary_names(state, acting, call);
    let text = match call {
        Management::CreateBot(arguments) => {
            let target = management_target_computer(state, acting, call);
            let computer = match arguments.computer {
                Some(BotComputer::Local) => target
                    .and_then(|computer| {
                        crate::run::naming::owned_computer_name(state, acting, computer)
                    })
                    .map_or_else(
                        || "on the Local Computer".to_owned(),
                        |name| format!("on Computer {name:?}"),
                    ),
                Some(BotComputer::Hosted) => "on a new Hosted Computer".to_owned(),
                Some(BotComputer::Id(computer)) => {
                    crate::run::naming::owned_computer_name(state, acting, computer).map_or_else(
                        || "on a Computer".to_owned(),
                        |name| format!("on Computer {name:?}"),
                    )
                }
                None => target
                    .and_then(|computer| state.computers.get(&computer))
                    .filter(|view| view.kind == "local")
                    .and_then(|view| {
                        crate::run::naming::owned_computer_name(state, acting, view.id)
                    })
                    .map_or_else(
                        || "on the Space Computer".to_owned(),
                        |name| format!("on Computer {name:?}"),
                    ),
            };
            let mut text = format!("Create Bot {:?} {computer}", arguments.name);
            if target.is_some_and(|computer| {
                target_computer_executes_without_asking(state, acting, computer)
            }) {
                text.push_str(" (this Computer is set to run your Bots directly)");
            }
            if let Some(instructions) = &arguments.instructions {
                text.push_str(&format!(
                    " with instructions {:?}",
                    instruction_preview(instructions)
                ));
            }
            let mut capabilities = Vec::new();
            for entry in &arguments.plugins {
                capabilities.push(plugin_enable_label(state, entry));
            }
            for entry in &arguments.skills {
                capabilities.push(skill_change_label(state, entry, "enable"));
            }
            if !capabilities.is_empty() {
                text.push_str(if arguments.instructions.is_some() {
                    ", "
                } else {
                    " with "
                });
                text.push_str(&capabilities.join(", "));
            }
            text
        }
        Management::UpdateBot(arguments) => {
            let mut changes = Vec::new();
            if let Some(name) = &arguments.name {
                changes.push(format!("name {name:?}"));
            }
            if let Some(model) = arguments.model {
                changes.push(format!("model {model}"));
            }
            if let Some(thinking) = arguments.thinking {
                changes.push(format!("thinking {thinking:?}").to_lowercase());
            }
            if let Some(instructions) = &arguments.instructions {
                changes.push(format!("instructions {:?}", sanitize_text(instructions)));
            } else if arguments.clear_instructions {
                changes.push("no instructions".to_owned());
            }
            for entry in &arguments.enable_plugins {
                changes.push(plugin_enable_label(state, entry));
            }
            for entry in &arguments.disable_plugins {
                changes.push(plugin_disable_label(state, entry));
            }
            for entry in &arguments.enable_skills {
                changes.push(skill_change_label(state, entry, "enable"));
            }
            for entry in &arguments.disable_skills {
                changes.push(skill_change_label(state, entry, "disable"));
            }
            let label = named.unwrap_or_else(|| arguments.bot.to_string());
            if changes.is_empty() {
                format!("Update Bot {label:?}")
            } else {
                format!("Update Bot {label:?}: {}", changes.join(", "))
            }
        }
        Management::UpdateGroup(arguments) => {
            let mut changes = Vec::new();
            if let Some(name) = &arguments.name {
                changes.push(format!("name {name:?}"));
            }
            if let Some(description) = &arguments.description {
                changes.push(format!("description {:?}", sanitize_text(description)));
            } else if arguments.clear_description {
                changes.push("no description".to_owned());
            }
            match arguments.archived {
                Some(true) => changes.push("archive".to_owned()),
                Some(false) => changes.push("restore".to_owned()),
                None => {}
            }
            let label = named.unwrap_or_else(|| arguments.group.to_string());
            if changes.is_empty() {
                format!("Update Group {label:?}")
            } else {
                format!("Update Group {label:?}: {}", changes.join(", "))
            }
        }
        Management::DeleteBot { .. } => format!(
            "Delete Bot {:?}",
            named.unwrap_or_else(|| "a Bot".to_owned())
        ),
        Management::CreateGroup(arguments) => {
            let mut members = arguments
                .users
                .iter()
                .map(|id| format!("User {:?}", user(*id)))
                .collect::<Vec<_>>();
            members.extend(
                arguments
                    .bots
                    .iter()
                    .map(|id| format!("Bot {:?}", bot(*id))),
            );
            let members = if members.is_empty() {
                "no members".to_owned()
            } else {
                members.join(", ")
            };
            let visibility = if arguments.public {
                "public"
            } else {
                "private"
            };
            format!(
                "Create {visibility} Group {:?} for {members}",
                arguments.name
            )
        }
        Management::AddGroupMember(arguments) => format!(
            "Add {} to Group {group:?}",
            member(arguments.member),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::RemoveGroupMember(arguments) => format!(
            "Remove {} from Group {group:?}",
            member(arguments.member),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::SetGroupGrant(arguments) => format!(
            "Set {} to {} in Group {group:?}",
            principal(arguments.principal),
            role(arguments.role),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::RevokeGroupGrant(arguments) => format!(
            "Revoke {} in Group {group:?}",
            principal(arguments.principal),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::SubscribeGroupBot(arguments) => format!(
            "Set Bot {:?} to {} in Group {group:?}",
            bot(arguments.bot),
            subscription(arguments.subscription),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::CreateBoard(arguments) => {
            let mut parts = Vec::new();
            for id in &arguments.users {
                parts.push(format!("User {:?} post", user(*id)));
            }
            for id in &arguments.bots {
                parts.push(format!("Bot {:?} post", bot(*id)));
            }
            if arguments.public {
                parts.push("Everyone read".to_owned());
            }
            if !arguments.claimants.is_empty() {
                let claimants = arguments
                    .claimants
                    .iter()
                    .map(|id| format!("Bot {:?}", bot(*id)))
                    .collect::<Vec<_>>();
                parts.push(format!("claimants {}", claimants.join(", ")));
            }
            if arguments.canvas.is_some() {
                parts.push("initial Canvas".to_owned());
            }
            if !arguments.tasks.is_empty() {
                parts.push(format!("{} Task(s)", arguments.tasks.len()));
            }
            let shared = !arguments.users.is_empty()
                || !arguments.bots.is_empty()
                || !arguments.claimants.is_empty()
                || arguments.public
                || arguments.tasks.iter().any(|task| task.assignee.is_some());
            let suffix = if parts.is_empty() {
                String::new()
            } else {
                format!(" with {}", parts.join(", "))
            };
            format!(
                "Create {}Board {:?}{suffix}",
                if shared { "shared " } else { "solo " },
                arguments.name
            )
        }
        Management::UpdateBoard(arguments) => {
            let board = named.unwrap_or_else(|| arguments.board.to_string());
            let mut changes = Vec::new();
            if let Some(name) = &arguments.name {
                changes.push(format!("name {name:?}"));
            }
            if let Some(description) = &arguments.description {
                changes.push(format!("description {:?}", sanitize_text(description)));
            } else if arguments.clear_description {
                changes.push("no description".to_owned());
            }
            if let Some(claimants) = &arguments.claimants {
                let claimants = claimants
                    .iter()
                    .map(|id| format!("Bot {:?}", bot(*id)))
                    .collect::<Vec<_>>();
                changes.push(if claimants.is_empty() {
                    "no claimants".to_owned()
                } else {
                    format!("claimants {}", claimants.join(", "))
                });
            }
            if let Some(tags) = &arguments.tags {
                changes.push(if tags.is_empty() {
                    "no labels".to_owned()
                } else {
                    format!("labels {}", tags.join(", "))
                });
            }
            for grant in &arguments.grants {
                changes.push(format!(
                    "grant {} {}",
                    principal(grant.principal),
                    role(grant.role)
                ));
            }
            for revoked in &arguments.revoke_grants {
                changes.push(format!("revoke {}", principal(*revoked)));
            }
            match arguments.archived {
                Some(true) => changes.push("archive".to_owned()),
                Some(false) => changes.push("restore".to_owned()),
                None => {}
            }
            if changes.is_empty() {
                format!("Update Board {board:?}")
            } else {
                format!("Update Board {board:?}: {}", changes.join(", "))
            }
        }
        Management::DeleteBoard { board } => {
            format!(
                "Delete Board {:?}",
                named.unwrap_or_else(|| board.to_string())
            )
        }
        Management::RouteToBoard(arguments) => {
            let target = named.unwrap_or_else(|| arguments.board.to_string());
            match (&arguments.canvas, &arguments.task) {
                (Some(canvas), None) => {
                    let mode = match canvas.mode {
                        neha_loop::tools::BoardCanvasMode::Append => "Append to",
                        neha_loop::tools::BoardCanvasMode::Replace => "Replace",
                    };
                    format!("{mode} Canvas on {target:?}")
                }
                (None, Some(task)) => {
                    let label = task
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|title| !title.is_empty())
                        .unwrap_or(&task.text);
                    format!("Create Task {:?} in {target:?}", sanitize_text(label))
                }
                _ => format!("Route to {target:?}"),
            }
        }
        Management::AddComputer(arguments) => match &arguments.name {
            Some(name) => format!(
                "Add Local Computer {:?} (pairing code {})",
                name.trim(),
                arguments.code
            ),
            None => format!("Add Local Computer (pairing code {})", arguments.code),
        },
        Management::AddSshComputer(arguments) => match ssh_create {
            Some(plan) => format!(
                "Add SSH Computer {:?} -> {}@{}:{} (fingerprint: {})",
                plan.target.name,
                plan.target.username,
                plan.target.host,
                plan.target.port,
                plan.host_key_fingerprint
            ),
            None => format!("Add SSH Computer {:?}", arguments.name),
        },
        Management::GrantComputer(arguments) => format!(
            "Grant Bot {:?} access to Computer {:?}",
            secondary.unwrap_or_else(|| arguments.bot.to_string()),
            named.unwrap_or_else(|| arguments.computer.to_string())
        ),
        Management::UngrantComputer(arguments) => format!(
            "Ungrant Bot {:?} access to Computer {:?}",
            secondary.unwrap_or_else(|| arguments.bot.to_string()),
            named.unwrap_or_else(|| arguments.computer.to_string())
        ),
        Management::MoveBot(arguments) => {
            let from = state
                .owned_bot(arguments.bot, acting)
                .map(|bot| crate::run::naming::visible_computer_name(state, acting, bot.computer))
                .unwrap_or_else(|| "its current Computer".to_owned());
            let to = crate::run::naming::visible_computer_name(state, acting, arguments.computer);
            format!(
                "Move Bot {:?} from Computer {:?} to Computer {:?}",
                named.unwrap_or_else(|| arguments.bot.to_string()),
                from,
                to
            )
        }
        Management::CreateInvitation(arguments) => {
            let target = match (arguments.landing_kind.as_deref(), arguments.landing_id) {
                (Some(kind), Some(_)) => match named {
                    Some(name) => match kind {
                        "board" => format!(" into Board {name:?}"),
                        "group" => format!(" into Group {name:?}"),
                        "bot" => format!(" to use Bot {name:?}"),
                        _ => format!(" into {kind} {name:?}"),
                    },
                    None => format!(" with a {kind} landing"),
                },
                _ => String::new(),
            };
            let max_uses = arguments.max_uses.unwrap_or(1);
            format!(
                "Create a Space invitation{target} (up to {max_uses} use{}, valid for 7 days)",
                if max_uses == 1 { "" } else { "s" }
            )
        }
        Management::UpdateComputer(arguments) => format!(
            "Update Neha on Computer {:?} to this Space's version",
            crate::run::naming::visible_computer_name(state, acting, arguments.computer)
        ),
        _ => format!("Manage Space with {}", call.name()),
    };
    clip_summary(&sanitize_text(&text))
}

/// Answers one Subagent catalog call from its SQL Thread anchor and rows.
pub fn subagent_catalog_answer(
    runs: &[neha_record::store::read::SubagentRun],
    one: Option<Id>,
) -> String {
    let mut grouped: std::collections::BTreeMap<Id, Vec<&neha_record::store::read::SubagentRun>> =
        std::collections::BTreeMap::new();
    for run in runs {
        grouped.entry(run.subagent).or_default().push(run);
    }
    for runs in grouped.values_mut() {
        runs.sort_by_key(|run| run.seq);
    }
    if let Some(id) = one {
        let Some(runs) = grouped.get(&id) else {
            return "No such Subagent belongs to this Conversation.".to_owned();
        };
        let latest = select_subagent_record(runs).expect("a grouped Subagent has at least one Run");
        return json!({
            "subagent": id,
            "title": latest.title,
            "status": latest.status,
            "run": latest.id,
            "started_at": latest.started_at,
            "error": latest.error,
            "steps": latest.steps,
            "plan": latest.plan,
            "runs": runs.len(),
            "output": latest.result,
            // The parent Run becomes tainted only when the child read text it
            // did not write. A record written before the flag existed fails
            // closed to tainted.
            "tainted": latest.tainted != Some(false),
            // The external level is narrower; a record written before it
            // existed fails closed to external.
            "external_taint": latest.external_taint != Some(false),
        })
        .to_string();
    }
    let mut items = Vec::new();
    for (id, runs) in grouped.iter().rev().take(20) {
        let latest = select_subagent_record(runs).expect("a grouped Subagent has at least one Run");
        items.push(json!({
            "subagent": id,
            "title": latest.title,
            "status": latest.status,
            "run": latest.id,
            "error": latest.error,
            "runs": runs.len(),
        }));
    }
    json!({"subagents": items}).to_string()
}

/// Answers one Subagent list call from the same snapshot as recovery history.
pub fn snapshot_subagent_list_answer(
    snapshot: &HistorySnapshot,
    bot: Id,
    chat: Id,
    acting: Id,
    parent_run: Id,
    one: Option<Id>,
) -> String {
    let thread = snapshot
        .run(parent_run)
        .and_then(|run| snapshot.message(run.message))
        .and_then(|message| message.thread_id);
    subagent_list_answer_from(
        snapshot.runs.values(),
        thread,
        |message| {
            snapshot
                .message(message)
                .and_then(|message| message.thread_id)
        },
        bot,
        chat,
        acting,
        one,
    )
}

pub fn select_subagent_record<'a>(
    runs: &[&'a neha_record::store::read::SubagentRun],
) -> Option<&'a neha_record::store::read::SubagentRun> {
    neha_record::state::select_subagent_run(runs.iter().copied(), |run| run.status, |run| run.seq)
}

fn select_subagent_view<'a>(
    runs: &[&'a neha_record::state::RunView],
) -> Option<&'a neha_record::state::RunView> {
    neha_record::state::select_subagent_run(runs.iter().copied(), |run| run.status, |run| run.seq)
}

fn subagent_list_answer_from<'a>(
    runs: impl Iterator<Item = &'a neha_record::state::RunView>,
    thread: Option<Id>,
    thread_of: impl Fn(Id) -> Option<Id>,
    bot: Id,
    chat: Id,
    acting: Id,
    one: Option<Id>,
) -> String {
    let mut grouped: std::collections::BTreeMap<Id, Vec<&neha_record::state::RunView>> =
        std::collections::BTreeMap::new();
    for run in runs {
        if run.chat == chat
            && run.bot == bot
            && run.acting == acting
            && thread_of(run.message) == thread
            && let Some(id) = run.subagent
        {
            grouped.entry(id).or_default().push(run);
        }
    }
    for runs in grouped.values_mut() {
        runs.sort_by_key(|run| run.seq);
    }
    if let Some(id) = one {
        let Some(runs) = grouped.get(&id) else {
            return "No such Subagent belongs to this Conversation.".to_owned();
        };
        let latest = select_subagent_view(runs).expect("a grouped Subagent has at least one Run");
        return json!({
            "subagent": id,
            "title": latest.subagent_title,
            "status": latest.status,
            "run": latest.id,
            "started_at": latest.started_at,
            "error": latest.error,
            "steps": latest.steps.len(),
            "plan": latest.plan.len(),
            "runs": runs.len(),
            "output": latest.result,
            "tainted": latest.tainted != Some(false),
            "external_taint": latest.external_taint != Some(false),
        })
        .to_string();
    }
    let mut items = Vec::new();
    for (id, runs) in grouped.iter().rev().take(20) {
        let latest = select_subagent_view(runs).expect("a grouped Subagent has at least one Run");
        items.push(json!({
            "subagent": id,
            "title": latest.subagent_title,
            "status": latest.status,
            "run": latest.id,
            "error": latest.error,
            "runs": runs.len(),
        }));
    }
    json!({"subagents": items}).to_string()
}

/// Returns the latest Run of one Subagent in the parent's Thread.
pub fn subagent_latest_run(
    state: &neha_record::state::State,
    bot: Id,
    chat: Id,
    acting: Id,
    parent_run: Id,
    subagent: Id,
) -> Option<neha_record::state::RunView> {
    let thread = state
        .runs
        .get(&parent_run)
        .and_then(|run| state.run_thread_id(run));
    subagent_latest_run_from(
        state.runs.values(),
        thread,
        |message| {
            state
                .runs
                .values()
                .find(|run| run.message == message && run.chat == chat && run.thread_id.is_some())
                .and_then(|run| run.thread_id)
        },
        bot,
        chat,
        acting,
        subagent,
    )
}

/// Returns the latest Run of one Subagent from a recovery history snapshot.
pub fn snapshot_subagent_latest_run(
    snapshot: &HistorySnapshot,
    bot: Id,
    chat: Id,
    acting: Id,
    parent_run: Id,
    subagent: Id,
) -> Option<neha_record::state::RunView> {
    let thread = snapshot
        .run(parent_run)
        .and_then(|run| snapshot.message(run.message))
        .and_then(|message| message.thread_id);
    subagent_latest_run_from(
        snapshot.runs.values(),
        thread,
        |message| {
            snapshot
                .message(message)
                .and_then(|message| message.thread_id)
        },
        bot,
        chat,
        acting,
        subagent,
    )
}

fn subagent_latest_run_from<'a>(
    runs: impl Iterator<Item = &'a neha_record::state::RunView>,
    thread: Option<Id>,
    thread_of: impl Fn(Id) -> Option<Id>,
    bot: Id,
    chat: Id,
    acting: Id,
    subagent: Id,
) -> Option<neha_record::state::RunView> {
    runs.filter(|run| {
        run.subagent == Some(subagent)
            && run.chat == chat
            && run.bot == bot
            && run.acting == acting
            && thread_of(run.message) == thread
    })
    .max_by_key(|run| run.seq)
    .cloned()
}
