//! The commands that create, configure, share, move, and delete Bots.
//!
//! The record is the authority for Bot access. Creation and movement share
//! the Computer assignment lock; the server admits a first move under the
//! Bot's Run lock. A recorded create answers only its creator. Bot shell and
//! Run execution stay in the parent module with their runtime helpers.

use std::collections::HashMap;

use neha::id::Id;
use neha::record::{
    Author, BotAccess, ComputerSharing, EventDraft, EventKind, FULL_ACCESS_CONSENT_VERSION,
    PageArchived,
};
use neha::surface::{
    BotComputer, BotCreate, BotPicture, BotSharing, BotUpdate, GummyMaterial, ThinkingLevel,
};
use rand::RngExt as _;
use serde_json::{Value, json};

use crate::computer_link::AccessCapabilities;
use crate::error::ApiError;
use crate::identity::Account;
use crate::seam::DeploymentModelCatalog;
use neha_bot::run::check_thinking_capability;
use neha_record::state::{
    BotUsage, BotView, ComputerView, ModelView, State, primary_bot_offer_command,
    primary_bot_restore_command,
};

use crate::commands::bot_capabilities::{
    BotCapabilities, PreparedCapabilities, apply_bot_capabilities,
};
use crate::commands::{
    CommandContext, Outcome, append, append_with_secrets, checked_grant, computer_users,
    discard_hosted_workspace, effective_space_default_model_id, existing, existing_outcome,
    fresh_hosted, hosted_workspace, json_error, load_deployment_catalog, local_computer,
    normalized_grants_for, offer_computer, read, recorded_outcome, replay_owned, stop_end_events,
    store_error, viewed_computer, viewed_computer_for,
};

/// Notes that a Bot was assigned to a Hosted Computer.
///
/// A non-default Hosted Computer clears `unassigned_since` so its archive
/// deadline is the full idle window again. An `archived` Computer is restored
/// when a Bot is assigned to it: the owner clearly intends to use it, and the
/// next Run would need its Workspace anyway.
async fn note_bot_assigned(
    context: &CommandContext<'_>,
    computer: Id,
    hosted: bool,
    non_default_hosted: bool,
) {
    let now = neha::time::Timestamp::now().as_microseconds();
    if hosted && non_default_hosted && context.store.workspace_archive_policy().is_active() {
        if let Err(error) = context.store.clear_computer_unassigned(computer, now).await {
            tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.assigned_failed",
                computer_id = %computer,
                error_message = neha::diagnostics::scrub_error(&error.to_string()).as_str(),
                "a Bot assignment could not clear the Computer's unassigned time"
            );
        } else if let Some(worker) = context.worker {
            let mut memory = worker.archive_memory();
            if let Some(row) = memory.rows.get_mut(&computer) {
                row.unassigned_since = None;
                row.updated_at = now;
            }
        }
    }
    if hosted
        && let Some(worker) = context.worker
        && worker.workspace_archive_state(computer)
            == neha_record_sql::store::archive::WorkspaceArchiveState::Archived
    {
        worker.clear_workspace_restore_backoff(computer);
        if worker.wake(computer).await.is_ok() {
            context.links.notify_change(computer);
        }
    }
}

/// Notes that the last Bot was removed from a non-default Hosted Computer.
async fn note_bot_unassigned(context: &CommandContext<'_>, computer: Id) {
    if !context.store.workspace_archive_policy().is_active() {
        return;
    }
    let now = neha::time::Timestamp::now().as_microseconds();
    if let Err(error) = context
        .store
        .record_computer_unassigned(computer, now)
        .await
    {
        tracing::warn!(
            target: "neha::worker",
            event = "worker.archive.unassigned_failed",
            computer_id = %computer,
            error_message = neha::diagnostics::scrub_error(&error.to_string()).as_str(),
            "removing the last Bot could not record the Computer's unassigned time"
        );
        return;
    }
    if let Some(worker) = context.worker {
        let mut memory = worker.archive_memory();
        match memory.rows.get_mut(&computer) {
            Some(row) => {
                row.unassigned_since.get_or_insert(now);
                row.updated_at = now;
            }
            None => {
                memory.rows.insert(
                    computer,
                    neha_record_sql::store::archive::WorkspaceArchiveRow {
                        computer_id: computer,
                        state: neha_record_sql::store::archive::WorkspaceArchiveState::Active,
                        last_awake_at: now,
                        unassigned_since: Some(now),
                        archive_generation: 0,
                        object_key: None,
                        sha256: None,
                        bytes: None,
                        updated_at: now,
                    },
                );
            }
        }
    }
}

/// Reads one Bot's retained token usage together with caller-scoped ledger costs.
async fn bot_usage_for_caller(
    context: &CommandContext<'_>,
    acting_user: Id,
    bot: Id,
) -> Result<BotUsage, ApiError> {
    let now = context.expiry.clock().now();
    let usage = context
        .store
        .reader()
        .bot_usage(bot, now)
        .await
        .map_err(store_error)?;
    let mut map = std::collections::HashMap::from([(bot, usage)]);
    neha_record::billing::fill_bot_usage_costs(
        context.store,
        acting_user,
        Some(bot),
        now,
        &mut map,
    )
    .await;
    Ok(map.remove(&bot).unwrap_or_default())
}

fn resolve_selectable_model(
    state: &State,
    deployment: Option<&DeploymentModelCatalog>,
    account: Id,
    bot_is_private: bool,
    selected: Id,
    missing_message: &str,
) -> Result<ModelView, ApiError> {
    if let Some(model) = state.models.get(&selected) {
        let provider = state
            .providers
            .get(&model.provider)
            .ok_or_else(|| ApiError::invalid_argument("the Model has no Provider"))?;
        use crate::model::personal::Refusal;
        match crate::model::personal::select(state, model, account, bot_is_private) {
            Ok(()) => {}
            Err(Refusal::NotOwner) => {
                return Err(ApiError::invalid_argument(missing_message));
            }
            Err(Refusal::Disabled) => {
                return Err(ApiError::forbidden(
                    crate::model::personal::DISABLED_MESSAGE,
                ));
            }
            Err(Refusal::NotPrivate) => {
                return Err(ApiError::invalid_argument(
                    "a Personal Model can only be used on a Bot that is private to its owner and outside shared containers; switch it to a Space or Deployment Model first",
                ));
            }
        }
        // A paused Provider or Model stays readable and listable, but a Run
        // would refuse it. Refuse the selection here with the Run's words, so
        // a Bot does not end up unable to start.
        if provider.enabled == Some(false) {
            return Err(ApiError::invalid_argument(
                "the Bot's Provider is disabled; enable it or choose another Model",
            ));
        }
        if model
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.enabled)
            == Some(false)
        {
            return Err(ApiError::invalid_argument(
                "the Bot's Model is disabled; choose another Model",
            ));
        }
        if !model.tools {
            return Err(ApiError::invalid_argument(
                "the Model cannot call tools, so a Bot cannot use it",
            ));
        }
        return Ok(model.clone());
    }
    if let Some(model) = deployment.and_then(|catalog| {
        catalog
            .models
            .iter()
            .find(|model| model.id == selected)
            .cloned()
    }) {
        if !model.tools {
            return Err(ApiError::invalid_argument(
                "the Model cannot call tools, so a Bot cannot use it",
            ));
        }
        return Ok(model);
    }
    Err(ApiError::invalid_argument(missing_message))
}

fn lookup_model_view<'a>(
    state: &'a State,
    deployment: Option<&'a DeploymentModelCatalog>,
    model_id: Id,
) -> Option<&'a ModelView> {
    state.models.get(&model_id).or_else(|| {
        deployment.and_then(|catalog| catalog.models.iter().find(|model| model.id == model_id))
    })
}

/// Returns a recorded Bot create's outcome, but only to the account that
/// created the Bot.
///
/// A result written before the top-level `user` existed names its creator as
/// `bot.owner`; the command fingerprint has already matched, so the fallback
/// can only replay the same create to that owner. Another account is refused
/// either way.
async fn replay_owned_bot_create(
    store: &dyn neha_record_sql::store::RecordBackend,
    command_id: Id,
    fingerprint: &str,
    account: &Account,
) -> Result<Option<Outcome>, ApiError> {
    let Some(record) = existing(store, command_id, fingerprint).await? else {
        return Ok(None);
    };
    let owner = record
        .result
        .as_ref()
        .and_then(|result| {
            result.get("user").and_then(Value::as_str).or_else(|| {
                result
                    .get("bot")
                    .and_then(|bot| bot.get("owner"))
                    .and_then(Value::as_str)
            })
        })
        .and_then(|owner| owner.parse::<Id>().ok());
    if owner != Some(account.id) {
        return Err(ApiError::forbidden(
            "a recorded command belongs to another User",
        ));
    }

    Ok(Some(existing_outcome(store, command_id, record).await?))
}

/// Returns a Bot as one User reads it.
///
/// The owner reads every field. Another User reads the Bot they may use, and
/// learns which Chat is theirs; the owner's local file access stays the
/// owner's.
fn viewed_bot(
    state: &State,
    bot: &BotView,
    viewer: Id,
    primary: Option<Id>,
    usage: BotUsage,
    owner_memory_counts: &HashMap<Id, u32>,
) -> Result<Value, ApiError> {
    let mut value = serde_json::to_value(bot).map_err(json_error)?;
    // Existing projection rows are not rebuilt when this rule lands. Hide any
    // departed named Users in both the owner's and a shared reader's view.
    value["access"] = serde_json::to_value(
        bot.access
            .clone()
            .normalized(|user| state.users.contains_key(&user)),
    )
    .map_err(json_error)?;
    value["usage"] = serde_json::to_value(usage).map_err(json_error)?;
    value["viewer_chat"] = json!(state.chat_with(bot.id, viewer).map(|chat| chat.id));
    value["primary"] = json!(viewer == bot.owner && primary == Some(bot.id));
    if viewer != bot.owner {
        value["full_access"] = json!(false);
        value["grants"] = json!([]);
        value["read_grants"] = json!([]);
        value["computer_access"] = json!({});
        value["granted_computers"] = json!([]);
        if let Some(object) = value.as_object_mut() {
            // The folder name belongs to the owner's Computer Workspace; a
            // shared reader sees the same shape as a Bot recorded before names
            // were locked.
            object.remove("workspace_dir");
            // Owner-only guidance: another reader learns neither how many
            // memories the owner keeps nor which Model the Bot uses.
            object.remove("owner_memory_count");
            object.remove("uses_personal_model");
        }
    } else {
        value["granted_computers"] = json!(state.granted_computers(bot.id));
        value["owner_memory_count"] = json!(owner_memory_counts.get(&bot.id).copied().unwrap_or(0));
        value["uses_personal_model"] = json!(state.bot_uses_personal_model(bot));
        hide_unreadable_workspace_dir(state, bot.computer, &mut value);
    }

    Ok(value)
}

/// Whether a Bot's locked folder name matches the folder its Computer serves.
///
/// An SSH Computer runs on another machine and has no reachable local folder
/// name to show, so its locked name is hidden. A Local Computer and an offline
/// or unknown Computer keep the name.
fn workspace_folder_visible(state: &State, computer: Id) -> bool {
    !state
        .computers
        .get(&computer)
        .is_some_and(|view| view.kind == "ssh")
}

/// Returns every folder name reserved in one Computer's Workspace, so a new
/// Bot there never inherits another Bot's files, including a deleted Bot's.
fn bot_workspace_existing_dirs(state: &State, computer: Id) -> Vec<String> {
    state
        .used_bot_workspace_dirs_for_computer(computer)
        .into_iter()
        .collect()
}

/// Removes `workspace_dir` from a Bot view when its Computer cannot serve
/// that folder.
fn hide_unreadable_workspace_dir(state: &State, computer: Id, value: &mut Value) {
    if !workspace_folder_visible(state, computer)
        && let Some(object) = value.as_object_mut()
    {
        object.remove("workspace_dir");
    }
}

/// Checks a Bot access a command asks for and returns it in its recorded form.
///
/// The owner is always allowed, so a named access never lists them; a name
/// list is ordered by identifier so two equivalent requests record the same
/// access, and an empty list names nobody to share with.
fn checked_bot_access(state: &State, owner: Id, access: BotAccess) -> Result<BotAccess, ApiError> {
    match access {
        BotAccess::Named { users } => {
            let mut users: Vec<Id> = users.into_iter().filter(|user| *user != owner).collect();
            users.sort_by_key(|user| user.to_string());
            users.dedup();
            if users.is_empty() {
                return Err(ApiError::invalid_argument(
                    "sharing a Bot with named Users needs at least one other User",
                ));
            }
            if let Some(missing) = users.iter().find(|user| !state.users.contains_key(user)) {
                return Err(ApiError::invalid_argument(format!(
                    "no such User: {missing}"
                )));
            }
            Ok(BotAccess::Named { users })
        }
        other => Ok(other),
    }
}

fn random_bot_picture() -> BotPicture {
    let mut rng = rand::rng();
    let material = GummyMaterial::ALL[rng.random_range(0..GummyMaterial::ALL.len())];
    BotPicture::Gummy { material }
}

// A create that names no picture still gets a persisted identity from the
// server's default engine (gummy), so the face does not change when the Bot is
// renamed.
fn bot_picture_for_create(picture: Option<BotPicture>) -> BotPicture {
    picture.unwrap_or_else(random_bot_picture)
}

/// The checked fields a new Bot records.
pub(super) struct BotCreateFields {
    /// Its trimmed, non-empty name.
    pub(super) name: String,
    /// Its chosen picture, when the caller named one.
    pub(super) picture: Option<BotPicture>,
    /// The lasting instructions it starts with.
    pub(super) instructions: Option<String>,
    /// The one-line description it starts with.
    pub(super) description: Option<String>,
}

/// Checks the name, picture, instructions, and description of a new Bot.
///
/// Every create path runs these checks before it reads the record, so a
/// refused argument and a retried command answer before anything is written.
pub(super) fn check_bot_create_fields(
    name: &str,
    picture: Option<BotPicture>,
    instructions: Option<String>,
    description: Option<String>,
) -> Result<BotCreateFields, ApiError> {
    let name = name.trim().to_owned();
    if name.is_empty() {
        return Err(ApiError::invalid_argument("a Bot needs a name"));
    }
    if let Some(picture) = picture {
        picture.validate().map_err(ApiError::invalid_argument)?;
    }
    let instructions = check_instructions(instructions)?;
    let description = crate::commands::check_description(description, false)?;
    Ok(BotCreateFields {
        name,
        picture,
        instructions,
        description,
    })
}

/// What a new Bot asks for before its Computer, folder, and drafts are planned.
pub(super) struct BotCreatePlanInput {
    /// Its checked fields.
    pub(super) fields: BotCreateFields,
    /// The Computer the caller named, or the offered default.
    pub(super) computer: Option<BotComputer>,
    /// The Model it asks for; absent uses the Space default.
    pub(super) model: Option<Id>,
    /// The thinking level it asks for; absent uses the Space default.
    pub(super) thinking: Option<ThinkingLevel>,
}

/// The work outside the record one Bot creation leaves behind.
#[derive(Clone)]
pub(super) struct BotCreateEffects {
    /// The Computer the Bot was assigned to.
    computer: Id,
    /// Whether the creation made its Computer.
    computer_created: bool,
    /// Whether that Computer runs Hosted.
    assigned_hosted: bool,
    /// Whether that Computer is a non-default Hosted Computer.
    assigned_non_default_hosted: bool,
    /// The process-local Workspace the creation made, when any.
    created_workspace: Option<std::path::PathBuf>,
}

impl BotCreateEffects {
    /// Discards a Computer and Workspace this creation made when the append
    /// fails or another task recorded the command first.
    pub(super) fn rollback(&self, context: &CommandContext<'_>) {
        if self.computer_created {
            discard_hosted_workspace(context, self.computer);
        }
        if let Some(workspace) = &self.created_workspace {
            let _ = std::fs::remove_dir_all(workspace);
        }
    }

    /// Notes the Computer assignment once the record holds the creation.
    pub(super) async fn note_assigned(&self, context: &CommandContext<'_>) {
        note_bot_assigned(
            context,
            self.computer,
            self.assigned_hosted,
            self.assigned_non_default_hosted,
        )
        .await;
    }
}

/// A planned Bot creation: identities, record drafts, and rollback work.
pub(super) struct BotCreatePlan {
    /// The new Bot.
    pub(super) bot: Id,
    /// Its owner 1:1 Chat.
    pub(super) chat: Id,
    /// Its assigned Computer.
    pub(super) computer: Id,
    /// The Computer as the result shows it.
    pub(super) computer_view: ComputerView,
    /// Its trimmed name.
    pub(super) name: String,
    /// Its checked instructions.
    pub(super) instructions: Option<String>,
    /// Its checked description.
    pub(super) description: Option<String>,
    /// The picture it records.
    pub(super) picture: BotPicture,
    /// The Model it records, when named.
    pub(super) model: Option<Id>,
    /// The thinking level it records, when named.
    pub(super) thinking: Option<ThinkingLevel>,
    /// The named Model's display name, when one was named.
    pub(super) created_model_name: Option<String>,
    /// Its locked workspace folder.
    pub(super) workspace_dir: String,
    /// Whether the owner reads the folder name.
    pub(super) visible_workspace_dir: bool,
    /// The creation events in record order: the Computer's creation when one
    /// is made, then the Bot and its Chat.
    pub(super) drafts: Vec<EventDraft>,
    /// The cleanup and assignment work outside the record.
    pub(super) effects: BotCreateEffects,
}

/// Plans one Bot creation under the caller's `approvals` and
/// `computer_assignments` locks.
///
/// The plan names the Bot, validates its Model and thinking level, picks or
/// creates its Computer, locks its workspace folder, and builds the
/// `BotCreated` and `ChatCreated` drafts without appending them. A caller
/// folds the drafts into its own single append; [`BotCreateEffects::rollback`]
/// discards a Computer or Workspace the plan made when that append fails.
pub(super) async fn plan_bot_create(
    context: &CommandContext<'_>,
    account: &Account,
    input: BotCreatePlanInput,
) -> Result<BotCreatePlan, ApiError> {
    let BotCreatePlanInput {
        fields:
            BotCreateFields {
                name,
                picture: chosen_picture,
                instructions,
                description,
            },
        computer: requested_computer,
        model,
        thinking,
    } = input;
    let deployment = load_deployment_catalog(context.delegated_models()).await;
    let policy = context.store.quota_policy().await.unwrap_or_default();
    let created_model_name = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let selected_view = if let Some(selected) = model {
            Some(resolve_selectable_model(
                &state,
                deployment.as_ref(),
                account.id,
                true,
                selected,
                "the selected Model does not exist",
            )?)
        } else {
            None
        };
        if let Some(level) = thinking {
            let effective_view = selected_view.as_ref().or_else(|| {
                effective_space_default_model_id(&state, &policy, deployment.as_ref())
                    .and_then(|id| lookup_model_view(&state, deployment.as_ref(), id))
            });
            if let Some(view) = effective_view {
                check_thinking_capability(view, level)?;
            }
        }
        selected_view.map(|view| view.name)
    };

    let bot = Id::new();
    let chat = Id::new();
    // A named Computer must be one the caller owns. Without a name the Bot
    // joins the offered Computer: a Space Computer when one can be provided,
    // otherwise the caller's paired Local Computer (or an Owner's local
    // default when the Space runs on their machine).
    let (computer, computer_view, created_computer, created_workspace) = match requested_computer {
        Some(BotComputer::Local) => {
            let view = local_computer(context.state, account.id)?.ok_or_else(|| {
                ApiError::invalid_argument(
                    "there is no Local Computer; run `neha computer pair` on this machine",
                )
            })?;
            (
                view.id,
                viewed_computer(
                    &view,
                    context.runtime,
                    context.links,
                    context.ssh,
                    context.worker,
                    context.compute_meter(),
                ),
                None,
                None,
            )
        }
        Some(BotComputer::Hosted) => {
            let (view, draft) = fresh_hosted(context, account)?;
            let workspace = local_workspace_rollback(context, true, &view);
            (
                view.id,
                viewed_computer(
                    &view,
                    context.runtime,
                    context.links,
                    context.ssh,
                    context.worker,
                    context.compute_meter(),
                ),
                Some(draft),
                workspace,
            )
        }
        Some(BotComputer::Id(computer)) => {
            let view = {
                let state = context
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                let mut view = state
                    .computers
                    .get(&computer)
                    .cloned()
                    .ok_or_else(|| ApiError::not_found("no such Computer"))?;
                if view.owner != account.id {
                    return Err(ApiError::not_found("no such Computer"));
                }
                if view.sharing == ComputerSharing::Exclusive
                    && !computer_users(&state, computer).is_empty()
                {
                    return Err(ApiError::invalid_argument(
                        "that Computer is exclusive and already has a Bot; make it shared first",
                    ));
                }
                if view.kind == "hosted" {
                    view.workspace = hosted_workspace(context, computer)?
                        .to_string_lossy()
                        .into_owned();
                }
                view
            };
            (
                computer,
                viewed_computer(
                    &view,
                    context.runtime,
                    context.links,
                    context.ssh,
                    context.worker,
                    context.compute_meter(),
                ),
                None,
                None,
            )
        }
        None => {
            let (view, draft) = offer_computer(context, account)?;
            let workspace = local_workspace_rollback(context, draft.is_some(), &view);
            (
                view.id,
                viewed_computer(
                    &view,
                    context.runtime,
                    context.links,
                    context.ssh,
                    context.worker,
                    context.compute_meter(),
                ),
                draft,
                workspace,
            )
        }
    };
    let computer_created = created_computer.is_some();
    // The Bot's folder name inside its Computer's Workspace is locked for the
    // Bot's lifetime. It never collides with another Bot's folder or with a
    // reserved device name, ignoring ASCII case.
    let (workspace_dir, visible_workspace_dir) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let workspace_dir = neha::folder::derive_bot_workspace_dir(
            &name,
            bot,
            bot_workspace_existing_dirs(&state, computer),
        );
        let visible = workspace_folder_visible(&state, computer);
        (workspace_dir, visible)
    };
    let assigned_hosted = computer_view.kind == "hosted";
    let assigned_non_default_hosted = assigned_hosted && !computer_view.space;
    let mut drafts = Vec::new();
    if let Some(draft) = created_computer {
        drafts.push(draft);
    }
    let picture = bot_picture_for_create(chosen_picture);
    let mut bot_created = json!({"bot": bot, "owner": account.id, "name": name, "computer": computer, "chat": chat, "thinking": thinking, "model": model, "picture": picture, "response_mode": "mentions", "manage_bots": false, "instructions": instructions, "workspace_dir": workspace_dir});
    if let Some(description) = &description {
        bot_created["description"] = json!(description);
    }
    drafts.push(EventDraft::new(
        EventKind::BotCreated,
        Author::User(account.id),
        bot_created,
    ));
    drafts.push(EventDraft::new(
        EventKind::ChatCreated,
        Author::User(account.id),
        json!({"chat": chat, "owner": account.id, "bot": bot}),
    ));
    Ok(BotCreatePlan {
        bot,
        chat,
        computer,
        computer_view,
        name,
        instructions,
        description,
        picture,
        model,
        thinking,
        created_model_name,
        workspace_dir,
        visible_workspace_dir,
        drafts,
        effects: BotCreateEffects {
            computer,
            computer_created,
            assigned_hosted,
            assigned_non_default_hosted,
            created_workspace,
        },
    })
}

pub(crate) async fn bot_create(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: BotCreate,
) -> Result<Outcome, ApiError> {
    bot_create_inner(
        context,
        account,
        command_id,
        fingerprint,
        arguments,
        BotCapabilities::default(),
        None,
        false,
    )
    .await
}

/// Creates a Bot and binds the Plugins and Skills its management call asks for
/// in the same atomic append.
#[allow(clippy::too_many_arguments)]
pub(super) async fn bot_create_with_capabilities(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: BotCreate,
    capabilities: BotCapabilities,
    prepared: &mut PreparedCapabilities,
    approved: bool,
) -> Result<Outcome, ApiError> {
    bot_create_inner(
        context,
        account,
        command_id,
        fingerprint,
        arguments,
        capabilities,
        Some(prepared),
        approved,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn bot_create_inner(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: BotCreate,
    capabilities: BotCapabilities,
    prepared: Option<&mut PreparedCapabilities>,
    approved: bool,
) -> Result<Outcome, ApiError> {
    let fields = check_bot_create_fields(
        &arguments.name,
        arguments.picture,
        arguments.instructions,
        arguments.description,
    )?;
    // A recorded create answers only its creator: its result names the Bot,
    // the Chat, and the Computer, so another account that knows the command
    // id and parameters must not read it.
    if let Some(outcome) =
        replay_owned_bot_create(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // A new Bot's inherited default Model and thinking level are checked
    // below. The approvals lock is the one a default Model change and a
    // Provider refresh take, so the answer stays true through the event; the
    // assignment lock then keeps two creates from making the same Space
    // Computer twice. Nothing takes the assignment lock before this one.
    let _decisions = context.locks.approvals().await;
    let _assignment = context.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_bot_create(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let plan = plan_bot_create(
        context,
        account,
        BotCreatePlanInput {
            fields,
            computer: arguments.computer,
            model: arguments.model,
            thinking: arguments.thinking,
        },
    )
    .await?;
    let effects = plan.effects.clone();
    let applied = match prepared {
        Some(prepared) => {
            match apply_bot_capabilities(
                context,
                account,
                plan.bot,
                None,
                &capabilities,
                prepared,
                approved,
            )
            .await
            {
                Ok(applied) => Some(applied),
                Err(error) => {
                    effects.rollback(context);
                    return Err(error);
                }
            }
        }
        None => None,
    };
    let mut created = json!({
            "id": plan.bot,
            "owner": account.id,
            "access": {"kind": "owner_only"},
            "manage_bots": false,
            "name": plan.name,
            "instructions": plan.instructions,
            "computer": plan.computer,
            "chat": plan.chat,
            "viewer_chat": plan.chat,
            "full_access": false,
            "grants": Vec::<String>::new(),
            "thinking": plan.thinking,
            "model": plan.model,
            "picture": plan.picture,
            "response_mode": "mentions",
            "usage": neha_record::state::BotUsage::default(),
    });
    if plan.visible_workspace_dir {
        created["workspace_dir"] = json!(plan.workspace_dir);
    }
    if let Some(description) = &plan.description {
        created["description"] = json!(description);
    }
    if let Some(name) = &plan.created_model_name {
        created["model_name"] = json!(name);
    }
    let mut result = json!({
        "bot": created,
        "computer": plan.computer_view,
        "chat": {"id": plan.chat, "owner": account.id, "bot": plan.bot},
        "user": account.id,
    });
    let mut drafts = Vec::new();
    let mut secret_writes = Vec::new();
    let mut component_drafts = Vec::new();
    let mut installed_any = false;
    if let Some(applied) = applied {
        installed_any = applied.installed_any;
        drafts.extend(applied.install_drafts);
        secret_writes.extend(applied.secret_writes);
        component_drafts = applied.component_drafts;
        if let Some(object) = result.as_object_mut()
            && let Some(fields) = applied.result.as_object()
        {
            for (key, value) in fields {
                object.insert(key.clone(), value.clone());
            }
        }
    }
    drafts.extend(plan.drafts);
    drafts.extend(component_drafts);
    let appended = match append_with_secrets(
        context.store,
        command_id,
        fingerprint.clone(),
        drafts,
        Some(result.clone()),
        secret_writes,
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
        return replay_owned_bot_create(context.store, command_id, &fingerprint, account)
            .await?
            .ok_or_else(|| ApiError::internal("the recorded Bot create vanished"));
    }
    if installed_any {
        context.mcp_tools.invalidate();
    }
    effects.note_assigned(context).await;
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Gives a User who has no Primary Bot one named `Neha`, and points the slot
/// at it.
///
/// Every Member has a built-in Primary Bot: a Space offers `Neha` even before
/// a default Model exists, so first-run onboarding happens inside `Neha`'s
/// Chat. The deterministic command is what makes the offer happen once per
/// User. A historical record that deleted every owned Bot still has the offer
/// recorded and `primary_bot_initialized` set; it restores one `Neha` through
/// the distinct restore command instead.
pub async fn ensure_primary_bot(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Option<Outcome>, ApiError> {
    // Fast path: once a User already has a Primary Bot, return without
    // contending on command write locks so concurrent WebSocket handshakes
    // never block behind in-flight writes.
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.users.contains_key(&account.id) || state.primary_bot(account.id).is_some() {
            return Ok(None);
        }
    }

    // An explicit set (including an old client's clear) and a Bot delete hold
    // the decisions lock, so the offer's read of no Primary Bot and its append
    // cannot land on either side of a User's own choice. The assignment lock
    // is the one every Bot create and Computer assignment takes, so a join or
    // a connection that races another cannot make a second Space Computer or Bot.
    let _decisions = context.locks.approvals().await;
    let _assignment = context.locks.computer_assignments().await;
    let restore = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        // A sign-in can arrive before the join's `UserJoined` event is applied.
        // The record refuses an event authored by a User it does not hold, so
        // the join makes the offer once it lands.
        if !state.users.contains_key(&account.id) {
            return Ok(None);
        }
        // A User who already has a Primary Bot is not offered another.
        if state.primary_bot(account.id).is_some() {
            return Ok(None);
        }
        // A historical record that already offered the initial Bot and then
        // deleted every owned Bot restores through its own deterministic
        // command instead of reusing the spent offer command.
        state.primary_bot_initialized(account.id)
    };

    let bot = Id::new();
    let chat = Id::new();
    let name = "Neha".to_owned();
    let picture = BotPicture::Gummy {
        material: GummyMaterial::Raspberry,
    };
    let (computer, created_computer) = offer_computer(context, account)?;
    let assigned_hosted = computer.kind == "hosted";
    let assigned_non_default_hosted = assigned_hosted && !computer.space;
    let computer_created = created_computer.is_some();
    let workspace = local_workspace_rollback(context, created_computer.is_some(), &computer);
    // The first Bot reads the same folder rules as `bot_create`: its folder
    // name is locked beside the Computer it lands on, so a later Bot named
    // `Neha` takes a suffixed folder instead of inheriting these files.
    let (workspace_dir, visible_workspace_dir) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let workspace_dir = neha::folder::derive_bot_workspace_dir(
            &name,
            bot,
            bot_workspace_existing_dirs(&state, computer.id),
        );
        let visible = workspace_folder_visible(&state, computer.id);
        (workspace_dir, visible)
    };
    let mut drafts = Vec::new();
    if let Some(draft) = created_computer {
        drafts.push(draft);
    }
    drafts.push(EventDraft::new(
        EventKind::BotCreated,
        Author::User(account.id),
        json!({"bot": bot, "owner": account.id, "name": name, "computer": computer.id, "chat": chat, "thinking": null, "model": null, "picture": picture, "manage_bots": false, "workspace_dir": workspace_dir}),
    ));
    drafts.push(EventDraft::new(
        EventKind::ChatCreated,
        Author::User(account.id),
        json!({"chat": chat, "owner": account.id, "bot": bot}),
    ));
    drafts.push(EventDraft::new(
        EventKind::UserPrimaryBotSet,
        Author::User(account.id),
        json!({"user": account.id, "bot": bot}),
    ));
    let mut result = json!({
        "bot": {
            "id": bot,
            "owner": account.id,
            "access": {"kind": "owner_only"},
            "manage_bots": false,
            "name": name,
            "computer": computer.id,
            "chat": chat,
            "viewer_chat": chat,
            "full_access": false,
            "grants": Vec::<String>::new(),
            "thinking": null,
            "model": null,
            "picture": picture,
            "usage": neha_record::state::BotUsage::default(),
        },
        "computer": viewed_computer(
                &computer,
                context.runtime,
                context.links,
                context.ssh,
                context.worker,
                context.compute_meter(),
            ),
        "chat": {"id": chat, "owner": account.id, "bot": bot},
        "primary_bot": bot,
        "user": account.id,
    });
    if visible_workspace_dir {
        result["bot"]["workspace_dir"] = json!(workspace_dir);
    }
    let offer = (
        primary_bot_offer_command(account.id),
        format!("primary_bot_init:{}", account.id),
    );
    let restore_command = (
        primary_bot_restore_command(account.id),
        format!("primary_bot_restore:{}", account.id),
    );
    let (first, second) = if restore {
        (restore_command, offer)
    } else {
        (offer, restore_command)
    };
    // The stable offer and restore commands can outlive the membership that
    // recorded them: a User who left and rejoined within the command-receipt
    // window has no Primary Bot while the old receipt still answers its
    // command id. Only the locks above serialize handshakes, so a still-empty
    // slot falls through to the other stable command and then to a fresh id.
    let mut attempt = 0;
    loop {
        attempt += 1;
        let (command, fingerprint) = match attempt {
            1 => first.clone(),
            2 => second.clone(),
            _ => {
                let command = Id::new();
                (
                    command,
                    format!("primary_bot_rejoin:{}:{command}", account.id),
                )
            }
        };
        let appended = match append(
            context.store,
            command,
            fingerprint,
            drafts.clone(),
            Some(result.clone()),
            None,
        )
        .await
        {
            Ok(appended) => appended,
            Err(error) => {
                if computer_created && computer.kind == "hosted" {
                    discard_hosted_workspace(context, computer.id);
                }
                if let Some(workspace) = &workspace {
                    let _ = std::fs::remove_dir_all(workspace);
                }
                return Err(error);
            }
        };
        if !appended.existing {
            note_bot_assigned(
                context,
                computer.id,
                assigned_hosted,
                assigned_non_default_hosted,
            )
            .await;
            return Ok(Some(Outcome {
                committed: appended.events.last().map(|event| event.seq),
                result,
                queued: Vec::new(),
                events: appended.events,
            }));
        }
        // The recorded command either belongs to a handshake that already
        // landed, or to an earlier membership whose Bot was removed.
        let still_empty = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state.primary_bot(account.id).is_none()
        };
        if !still_empty || attempt >= 3 {
            if computer_created && computer.kind == "hosted" {
                discard_hosted_workspace(context, computer.id);
            }
            if let Some(workspace) = &workspace {
                let _ = std::fs::remove_dir_all(workspace);
            }
            return Ok(None);
        }
    }
}

/// Returns the path only when this attempt created a process-local Workspace.
/// Worker-backed Computers leave all Workspace cleanup to the Supervisor.
fn local_workspace_rollback(
    context: &CommandContext<'_>,
    computer_created: bool,
    computer: &neha_record::state::ComputerView,
) -> Option<std::path::PathBuf> {
    (computer_created && computer.kind == "hosted" && !context.hosted.is_worker())
        .then(|| std::path::PathBuf::from(&computer.workspace))
}

/// Moves a Bot to another Computer its owner owns.
///
/// A move only writes the record: the Bot keeps its Chat, Messages, memory,
/// and delivered Files, while its working files stay on the old Computer. The
/// run queue is woken so runs that were waiting for the old Computer start on
/// the new one; a run already working keeps the Computer it started on.
pub(crate) async fn bot_move(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    computer: Id,
) -> Result<Outcome, ApiError> {
    // Authorization runs before any replay: the recorded result names the Bot
    // and both Computers, so an account that does not own them must not read
    // it. The Computer the command saw is read here, before it waits for the
    // Bot's admit lock: a move that waited behind another move is refused
    // instead of silently becoming a second, different move.
    let observed = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let owned = state
            .owned_bot(bot, account.id)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let to_view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if to_view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        owned.computer
    };
    // A recorded move answers from the record; it must not hold the Bot's
    // place while it waits for the recorded result.
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    // Taking the next place and recording the move happen under the Bot's
    // admit lock, so its check of the Bot's Computer and the event it appends
    // cannot interleave with another move, or with the pump starting the next
    // run. Global lock order: Bot admit, then Computer assignments.
    let _admit = context.runs.admit(bot).await;
    // The Computer's sharing and occupancy are read under the assignment lock:
    // a ComputerUpdate that holds it could otherwise switch this Computer to
    // Exclusive between the snapshot and the move.
    let _assignment = context.locks.computer_assignments().await;
    let (bot_view, from_view, to_view, from_last) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot_view = state
            .owned_bot(bot, account.id)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        if state.bots.get(&bot).map(|bot| bot.computer) != Some(observed) {
            return Err(ApiError::invalid_argument(
                "the Bot moved while the command was waiting; show it and try again",
            ));
        }
        let from_view = state
            .computers
            .get(&bot_view.computer)
            .cloned()
            .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
        let to_view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if to_view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        let from_last = state
            .bots
            .values()
            .all(|other| other.id == bot || other.computer != from_view.id);
        (bot_view, from_view, to_view, from_last)
    };
    if bot_view.computer == computer {
        return Err(ApiError::invalid_argument(
            "the Bot already works on that Computer",
        ));
    }
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if state.bots.values().any(|other| {
            other.computer == computer
                && other.id != bot
                && other
                    .effective_workspace_dir()
                    .eq_ignore_ascii_case(&bot_view.effective_workspace_dir())
        }) {
            return Err(ApiError::invalid_argument(
                "another Bot on that Computer already uses this Bot's folder",
            ));
        }
        let folder = bot_view.effective_workspace_dir().to_ascii_lowercase();
        if state
            .used_bot_workspace_dirs_for_computer(computer)
            .contains(&folder)
            && state.workspace_folder_owner(computer, &folder) != Some(bot)
        {
            return Err(ApiError::invalid_argument(
                "another Bot or a deleted Bot's folder on that Computer already reserves this Bot's folder",
            ));
        }
    }
    if to_view.sharing == ComputerSharing::Exclusive {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        // The moving Bot may already hold a Grant on its destination. The
        // reducer excludes that Bot from its exclusive occupancy check, so the
        // command must exclude it too; it is not another owner of the machine.
        if computer_users(&state, computer)
            .iter()
            .any(|user| *user != bot)
        {
            return Err(ApiError::invalid_argument(
                "that Computer is exclusive and already has a Bot; make it shared first",
            ));
        }
    }
    // Neither a Hosted nor an SSH Computer serves granted folders or full
    // access.
    if to_view.kind != "local" && (!bot_view.grants.is_empty() || bot_view.full_access) {
        return Err(ApiError::invalid_argument(
            "a Hosted or SSH Computer serves no granted folders or full access; revoke the Bot's access before moving it there",
        ));
    }
    // A Local target must serve the access the Bot carries. Unknown access
    // (the machine has not greeted this Space process yet) is treated as
    // unsupported, as it is for a widening update.
    if to_view.kind == "local" {
        let access = context
            .links
            .access_capabilities(computer)
            .unwrap_or_else(|| AccessCapabilities::unsupported_for_workspace(&to_view.workspace));
        let path_style = neha_bot::computer_access::computer_path_style(
            &to_view,
            None,
            context.links.declared_path_style(computer),
        );
        if bot_view
            .grants
            .iter()
            .any(|grant| neha::folder::normalize_recorded_for(grant, path_style).is_err())
        {
            return Err(ApiError::invalid_argument(
                "the Bot's grants do not match this Computer's path style; revoke them before moving it there",
            ));
        }
        if !bot_view.grants.is_empty() && !access.grants {
            return Err(ApiError::invalid_argument(
                "this Local Computer does not support granted folders; revoke the Bot's grants before moving it there",
            ));
        }
        if bot_view.full_access && !access.full_access {
            return Err(ApiError::invalid_argument(
                "this Local Computer does not support full access; turn the Bot's full access off before moving it there",
            ));
        }
    }

    let mut moved = bot_view;
    moved.usage = bot_usage_for_caller(context, account.id, moved.id).await?;
    moved.computer = computer;
    let (visible_folder, access) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            workspace_folder_visible(&state, computer),
            moved
                .access
                .clone()
                .normalized(|user| state.users.contains_key(&user)),
        )
    };
    moved.access = access;
    let mut result = json!({
        "bot": moved,
        "from": viewed_computer(
                &from_view,
                context.runtime,
                context.links,
                context.ssh,
                context.worker,
                context.compute_meter(),
            ),
        "to": viewed_computer(
                &to_view,
                context.runtime,
                context.links,
                context.ssh,
                context.worker,
                context.compute_meter(),
            ),
    });
    if !visible_folder && let Some(object) = result["bot"].as_object_mut() {
        object.remove("workspace_dir");
    }
    let draft = EventDraft::new(
        EventKind::BotMoved,
        Author::User(account.id),
        json!({"bot": bot, "from": from_view.id, "to": computer}),
    );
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
    if from_last && from_view.kind == "hosted" && !from_view.space {
        note_bot_unassigned(context, from_view.id).await;
    }
    let to_hosted = to_view.kind == "hosted";
    note_bot_assigned(context, to_view.id, to_hosted, to_hosted && !to_view.space).await;

    // A watch on the old Computer ends with the move: the Bot's screen is on
    // its new Computer now, whatever a client's list of Computers says. The
    // screen's guards stay held from the end through the record of what the
    // end does: a claim, a release, or another wait transition of the screen
    // the Bot left is ordered before or after the whole move.
    #[cfg(any(test, feature = "test-support"))]
    context.screens.pause_move(bot).await;
    let guards = context
        .screens
        .lock_controls_for_bot(bot)
        .await
        .map_err(|_| ApiError::internal("state lock"))?;
    let ended = context.screens.close_for_bot_locked(bot);
    for screen in &ended.sessions {
        if let Some(link) = context.links.link(screen.computer) {
            link.notify(neha_computer::HostFrame::ScreenClose {
                session: screen.session.clone(),
            });
        }
    }
    // A run of the Bot that stood aside for the screen it left resumes too:
    // the screen it waited for belongs to the old Computer now. The end of the
    // control and that resume are recorded together, so a restart reads the
    // same state, and the record names the move as what ended it.
    let resumed = match &ended.control {
        Some(control) => {
            crate::screens::control_resume_drafts(context.state, control.computer, bot)
                .map_err(store_error)?
        }
        None => Vec::new(),
    };
    let mut queued = crate::screens::control::resumed_bots(&resumed);
    if !queued.contains(&bot) {
        queued.push(bot);
    }
    let mut drafts = Vec::new();
    if let Some(control) = &ended.control {
        drafts.push(crate::screens::control::control_moved_draft(control, bot));
    }
    drafts.extend(resumed);
    // The move and the control changes it caused are returned together, in
    // record order: the command surface broadcasts the list, so a subscriber
    // never meets the later control events before the move and advances its
    // cursor past it.
    let mut events = appended.events;
    if !drafts.is_empty() {
        let recorded = append(
            context.store,
            Id::new(),
            format!("screen.control:move:{bot}"),
            drafts,
            None,
            None,
        )
        .await?;
        events.extend(recorded.events);
        events.sort_by_key(|event| event.seq);
    }
    // The record holds the end this move caused, so the Computer hears the
    // generation that end left on its screen.
    if let Some(control) = &ended.control {
        crate::screens::control::notify_control_moved(
            context.links,
            context.state,
            control,
            bot,
            None,
        );
    }
    let committed = events.last().map(|event| event.seq);
    drop(guards);
    // Background processes keep running on the old Computer after the Bot's
    // record moves. End them there before the move's new work starts: a
    // process left behind would keep editing the machine the Bot no longer
    // works on.
    if let Some(cleanup) = background_cleanup(context) {
        cleanup.bot_on_computer(bot, from_view.id).await;
    }

    Ok(Outcome {
        committed,
        result,
        // Wakes the Bot's pump: runs that were waiting for the old Computer
        // can start now, and one that stood aside for its old screen resumes.
        queued,
        events,
    })
}

/// Deletes a Bot, stops its work, and leaves tombstones in its Groups.
pub(crate) async fn bot_delete(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
) -> Result<Outcome, ApiError> {
    bot_delete_inner(
        context,
        account,
        command_id,
        fingerprint,
        bot,
        Some("its Bot was deleted"),
    )
    .await
}

pub(crate) async fn bot_delete_inner(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    notice_reason: Option<&str>,
) -> Result<Outcome, ApiError> {
    if let Some(mut outcome) =
        replay_owned(context.store, command_id, &fingerprint, account).await?
    {
        // The deletion committed before its follow-up work; a retry repeats
        // the same recorded Board set and still clears the deleted Bot's
        // channel target.
        let boards = deleted_bot_boards(&outcome.result);
        let queued = finish_deleted_bot(context, &boards, bot, &outcome.result).await?;
        outcome.queued = queued;
        return Ok(outcome);
    }
    // Deleting a Bot that may be its owner's Primary Bot waits for a
    // management write that already passed its check; the tool's own delete
    // holds the lock already.
    let _management = if context.management_held {
        None
    } else {
        Some(context.locks.management().await)
    };
    let _library = context.locks.library().await;
    let _decisions = context.locks.approvals().await;
    // A standalone Board holds its own Grants, claimant list, and Task
    // assignees, so its container lock serializes with the deletion too.
    let containers = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .owned_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        // A Member's own delete leaves their built-in Primary Bot in place.
        // The departure cleanup (notice_reason None) is the only path that
        // disposes of a Member's Primary Bot with the rest of their assets.
        if notice_reason.is_some() && state.primary_bot(account.id) == Some(bot) {
            return Err(ApiError::invalid_argument("Primary Bot cannot be deleted"));
        }
        let mut containers = state
            .groups
            .keys()
            .copied()
            .chain(
                state
                    .boards
                    .values()
                    .filter(|board| board.standalone)
                    .map(|board| board.board),
            )
            .collect::<Vec<_>>();
        containers.sort_unstable();
        containers.dedup();
        containers
    };
    let _groups = context.locks.groups().lock_many(&containers).await;
    let _admit = context.runs.admit(bot).await;
    let _gate = context.runs.gate(bot).await;
    // Viewer registration and its final ScreenOpen take this lock. The
    // per-Bot admit serializes the chains; after it, the gate precedes
    // assignments as documented on `CommandContext::computer_assignments`,
    // so a watch cannot attach between deletion's inspection and its commit.
    let _assignment = context.locks.computer_assignments().await;
    if let Some(mut outcome) =
        replay_owned(context.store, command_id, &fingerprint, account).await?
    {
        drop(_assignment);
        drop(_gate);
        drop(_admit);
        drop(_groups);
        drop(_decisions);
        drop(_library);
        drop(_management);
        let boards = deleted_bot_boards(&outcome.result);
        let queued = finish_deleted_bot(context, &boards, bot, &outcome.result).await?;
        outcome.queued = queued;
        return Ok(outcome);
    }
    let plan = collect_bot_delete_plan(context, account, bot, notice_reason).await?;
    // Inspect the screen before BotDeleted removes the Bot's Computer. The
    // release and the waits it settles commit with the delete, while a shared
    // Local screen's generation can still advance for the Bots that survive.
    let guards = context
        .screens
        .lock_controls_for_bot(bot)
        .await
        .map_err(|_| ApiError::internal("state lock"))?;
    let ended = context.screens.inspect_for_bot_locked(bot);
    #[cfg(any(test, feature = "test-support"))]
    context.screens.pause_move(bot).await;
    let mut resumed = match &ended.control {
        Some(control) => {
            crate::screens::control_resume_drafts(context.state, control.computer, bot)
                .map_err(store_error)?
        }
        None => Vec::new(),
    };
    resumed.retain(|draft| !matches!(draft.author, Author::Bot(owner) if owner == bot));
    let mut queued = crate::screens::control::resumed_bots(&resumed);
    let drafts = build_bot_delete_drafts(account.id, bot, &plan, ended.control.as_ref(), resumed)?;
    // The recorded Board set is the deletion's scheduling tail, so a replay
    // repeats exactly the Boards this commit touched.
    let mut result = json!({"bot": bot, "deleted": true, "user": account.id});
    result["boards"] = json!(plan.scheduled_boards);
    // The last Bot on a non-default Hosted Computer leaves it unassigned;
    // the deletion itself commits below, so this is read before the record
    // drops the Bot.
    let (unassigned_computer, release_generation, workspace_cleanup) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let computer = state.bots.get(&bot).map(|view| view.computer);
        let unassigned = computer.filter(|computer| {
            state
                .computers
                .get(computer)
                .is_some_and(|view| view.kind == "hosted" && !view.space)
                && state
                    .bots
                    .values()
                    .all(|other| other.id == bot || other.computer != *computer)
        });
        let release_generation = ended.control.as_ref().map(|control| {
            state
                .screen_generation(control.computer, bot)
                .saturating_add(1)
        });
        // The Bot directory is cleaned after the deletion commits, so its
        // Computer and locked folder name are read before the record drops it.
        let workspace_cleanup = state
            .bots
            .get(&bot)
            .map(|view| (view.computer, view.effective_workspace_dir().into_owned()));
        (unassigned, release_generation, workspace_cleanup)
    };
    if let Some((computer, workspace_dir)) = &workspace_cleanup {
        result["workspace_computer"] = json!(computer);
        result["workspace_dir"] = json!(workspace_dir);
    }
    // A Page the deletion removes must stop serving its public snapshot
    // before the event commits; the sealed token goes with it.
    for page in &plan.deleted_bot_pages {
        if let Some(link) = context
            .store
            .reader()
            .page_public_link(*page)
            .await
            .map_err(store_error)?
        {
            super::page::delete_public_link_assets(context, *page, &link.token_hash).await?;
        }
    }
    // A deleted Bot's public template link stops serving before the event
    // commits; the sealed token and snapshot go with it, and the projection
    // clears the row with the deletion.
    if let Some(link) = context
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .map_err(store_error)?
    {
        super::bot_template_link::delete_template_link_assets(context, bot, &link).await?;
    }
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    // The deletion is committed; container locks are no longer needed, and
    // scheduling below acquires them in the documented order.
    drop(_groups);
    if appended.existing {
        let mut outcome = recorded_outcome(context.store, command_id).await?;
        drop(guards);
        drop(_assignment);
        drop(_gate);
        drop(_admit);
        drop(_decisions);
        drop(_library);
        drop(_management);
        let boards = deleted_bot_boards(&outcome.result);
        let queued = finish_deleted_bot(context, &boards, bot, &outcome.result).await?;
        outcome.queued = queued;
        return Ok(outcome);
    }
    // Nothing was torn down before the append. A failed delete left the watch
    // and its control intact for a retry; a committed delete now ends both.
    super::runs::release_ended_executions(context, &appended.events);
    let closed = context.screens.close_for_bot_locked(bot);
    for screen in &closed.sessions {
        if let Some(link) = context.links.link(screen.computer) {
            link.notify(neha_computer::HostFrame::ScreenClose {
                session: screen.session.clone(),
            });
        }
    }
    if let Some(control) = &ended.control {
        crate::screens::control::notify_control_moved(
            context.links,
            context.state,
            control,
            bot,
            release_generation,
        );
    }
    drop(guards);
    drop(_assignment);
    drop(_gate);
    drop(_admit);
    drop(_decisions);
    drop(_library);
    drop(_management);
    if let Some(computer) = unassigned_computer {
        note_bot_unassigned(context, computer).await;
    }

    // Releasing a claimed Task or clearing an assignee can make a ready Task
    // runnable on a Board that still has an idle claimant. The channel target
    // is cleared whether or not that scheduling pass succeeds.
    queued.extend(finish_deleted_bot(context, &plan.scheduled_boards, bot, &result).await?);

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued,
        events: appended.events,
    })
}

/// The read-only plan a Bot deletion commits and its draft assembly input.
struct BotDeletePlan {
    member_groups: Vec<Id>,
    tombstone_groups: Vec<Id>,
    deleted_bot_pages: Vec<Id>,
    archived_pages: Vec<Id>,
    bound_tasks: Vec<(Id, Id, Id, Id)>,
    assigned_tasks: Vec<(Id, Id)>,
    board_grants: Vec<Id>,
    board_claimants: Vec<(Id, Vec<Id>)>,
    scheduled_boards: std::collections::BTreeSet<Id>,
    run_drafts: Vec<EventDraft>,
    notice_drafts: Vec<Vec<EventDraft>>,
}

/// Reads everything a Bot deletion needs while the caller holds its locks.
///
/// This plan only reads the record and Hot state and builds the stopped-Run
/// drafts; it acquires no locks and changes no state. The caller passes it to
/// [`build_bot_delete_drafts`] to assemble the single deletion commit.
async fn collect_bot_delete_plan(
    context: &CommandContext<'_>,
    account: &Account,
    bot: Id,
    notice_reason: Option<&str>,
) -> Result<BotDeletePlan, ApiError> {
    let history_groups = context
        .store
        .reader()
        .bot_affected_groups(bot)
        .await
        .map_err(store_error)?;
    let (member_groups, tombstone_groups) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .owned_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let mut affected = state
            .groups
            .iter()
            .filter(|(_, group)| {
                group
                    .members
                    .iter()
                    .any(|member| member.member == neha::record::GroupMemberRef::Bot { id: bot })
            })
            .map(|(group, _)| *group)
            .collect::<Vec<_>>();
        let member_groups = affected.clone();
        affected.extend(
            state
                .boards
                .values()
                .filter(|board| {
                    board.standalone
                        && board.members.iter().any(|grant| {
                            grant.member == neha::record::GroupMemberRef::Bot { id: bot }
                        })
                })
                .map(|board| board.board),
        );
        affected.extend(history_groups);
        affected.sort_unstable();
        affected.dedup();
        affected.retain(|container| {
            neha_record::state::StateAccess::is_threaded_container(&*state, *container)
        });
        (member_groups, affected)
    };
    // Pages owned by the deleting User are removed by the BotDeleted cascade;
    // the others get a read-only PageArchived and keep their public link.
    let reader = context.store.reader();
    let mut deleted_bot_pages = Vec::new();
    let mut archived_pages = Vec::new();
    let mut after = None;
    loop {
        let window = reader
            .pages_by_bot_page(bot, after, neha_record::store::read::READ_BATCH_ROWS)
            .await
            .map_err(store_error)?;
        for page in window.pages {
            if page.owner == account.id {
                if !page.read_only {
                    deleted_bot_pages.push(page.id);
                }
            } else {
                archived_pages.push(page.id);
            }
        }
        match window.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    let bound_tasks: Vec<(Id, Id, Id, Id)> = context
        .store
        .reader()
        .bound_tasks(None, Some(bot))
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|task| (task.task, task.group, task.thread, task.owner))
        .collect();
    let runs = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut runs = state
            .runs
            .values()
            .filter(|run| run.bot == bot && run.status.is_active())
            .cloned()
            .collect::<Vec<_>>();
        runs.sort_by_key(|run| run.seq);
        runs
    };
    let assigned_tasks: Vec<(Id, Id)> = context
        .store
        .reader()
        .tasks_by_assignee(bot)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|task| (task.task, task.group))
        .collect();
    // A deleted Bot leaves no standalone Board Grant, claimant entry, or Task
    // assignee behind. The cleanup commits with the deletion, so no scheduler
    // or reader observes the Bot gone while a Board still names it.
    let (board_grants, board_claimants, assigned_tasks, scheduled_boards) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut board_grants = Vec::new();
        let mut board_claimants = Vec::new();
        let mut scheduled_boards = std::collections::BTreeSet::new();
        for board in state.boards.values().filter(|board| board.standalone) {
            if board
                .members
                .iter()
                .any(|grant| grant.member == neha::record::GroupMemberRef::Bot { id: bot })
            {
                board_grants.push(board.board);
                scheduled_boards.insert(board.board);
            }
            if board.claimants.contains(&bot) {
                board_claimants.push((
                    board.board,
                    board
                        .claimants
                        .iter()
                        .copied()
                        .filter(|claimant| *claimant != bot)
                        .collect::<Vec<_>>(),
                ));
                scheduled_boards.insert(board.board);
            }
        }
        for (_, group) in &assigned_tasks {
            if state
                .boards
                .get(group)
                .is_some_and(|board| board.standalone)
            {
                scheduled_boards.insert(*group);
            }
        }
        for (_, group, _, _) in &bound_tasks {
            if state
                .boards
                .get(group)
                .is_some_and(|board| board.standalone)
            {
                scheduled_boards.insert(*group);
            }
        }
        (
            board_grants,
            board_claimants,
            assigned_tasks,
            scheduled_boards,
        )
    };
    let notice_drafts = match notice_reason {
        Some(reason) => {
            let affected_work = crate::commands::member_leave::affected_work_by_others_for_bot(
                context, account.id, bot,
            )?;
            crate::commands::member_leave::affected_work_drafts(
                context,
                &affected_work,
                reason,
                true,
            )?
        }
        None => Vec::new(),
    };
    let mut run_drafts = Vec::new();
    for run in runs {
        run_drafts.extend(stop_end_events(context, &run).await?);
    }
    Ok(BotDeletePlan {
        member_groups,
        tombstone_groups,
        deleted_bot_pages,
        archived_pages,
        bound_tasks,
        assigned_tasks,
        board_grants,
        board_claimants,
        scheduled_boards,
        run_drafts,
        notice_drafts,
    })
}

fn build_bot_delete_drafts(
    account: Id,
    bot: Id,
    plan: &BotDeletePlan,
    control: Option<&crate::screens::EndedControl>,
    resumed: Vec<EventDraft>,
) -> Result<Vec<EventDraft>, ApiError> {
    let mut drafts = Vec::new();
    for &(task, _, _, owner) in &plan.bound_tasks {
        drafts.push(EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(account),
            serde_json::to_value(neha::record::TaskStateChanged {
                task,
                state: neha::record::TaskState::Ready,
                run: None,
                bot: None,
                by: owner,
                reason: Some("the Bot that claimed the Task was deleted".to_owned()),
            })
            .map_err(crate::commands::json_error)?,
        ));
    }
    for &(task, _) in &plan.assigned_tasks {
        drafts.push(EventDraft::new(
            EventKind::TaskUpdated,
            Author::User(account),
            serde_json::to_value(neha::record::TaskUpdated {
                task,
                assignee: None,
                clear_assignee: Some(true),
                tags: None,
                needs: None,
            })
            .map_err(json_error)?,
        ));
    }
    drafts.extend(plan.run_drafts.iter().cloned());
    for group in &plan.member_groups {
        drafts.push(EventDraft::new(
            EventKind::GroupGrantRevoked,
            Author::User(account),
            json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot},
            }),
        ));
    }
    for board in &plan.board_grants {
        drafts.push(EventDraft::new(
            EventKind::BoardGrantRevoked,
            Author::User(account),
            serde_json::to_value(neha::record::BoardGrantRevoked {
                board: *board,
                principal: neha::record::GroupPrincipal::Bot { id: bot },
            })
            .map_err(json_error)?,
        ));
    }
    for (board, claimants) in &plan.board_claimants {
        drafts.push(EventDraft::new(
            EventKind::BoardUpdated,
            Author::User(account),
            serde_json::to_value(neha::record::BoardUpdated {
                board: *board,
                name: None,
                claimants: Some(claimants.clone()),
                tags: None,
                description: None,
                clear_description: false,
            })
            .map_err(json_error)?,
        ));
    }
    for &page in &plan.archived_pages {
        drafts.push(EventDraft::new(
            EventKind::PageArchived,
            Author::User(account),
            serde_json::to_value(PageArchived {
                page,
                bot,
                archived_by: account,
            })
            .map_err(json_error)?,
        ));
    }
    if let Some(control) = control {
        drafts.push(crate::screens::control::control_released_draft(
            control, bot,
        ));
    }
    drafts.extend(resumed);
    drafts.push(EventDraft::new(
        EventKind::BotDeleted,
        Author::User(account),
        json!({"bot": bot, "deleted_by": account, "groups": plan.tombstone_groups}),
    ));
    for notice in &plan.notice_drafts {
        drafts.extend(notice.iter().cloned());
    }
    Ok(drafts)
}

/// Schedules every Board a Bot deletion left with work that may now run.
async fn schedule_deleted_bot_boards(
    context: &CommandContext<'_>,
    boards: &std::collections::BTreeSet<Id>,
) -> Result<Vec<Id>, ApiError> {
    let mut queued = Vec::new();
    for board in boards {
        queued.extend(
            crate::commands::schedule_container(
                context.store,
                context.state,
                context.locks.groups(),
                context.runs,
                *board,
                context.config.limits.max_concurrent_runs_per_bot,
            )
            .await?,
        );
    }
    Ok(queued)
}

/// Repeats the work a committed Bot deletion does outside its transaction.
///
/// The Boards are the ones the commit recorded, so a replay schedules the same
/// set the first attempt did. The channel target cleanup runs whether or not
/// that scheduling succeeds: a removed Bot must never stay an explicit target,
/// while its connection keeps following the User's Primary Bot.
async fn finish_deleted_bot(
    context: &CommandContext<'_>,
    boards: &std::collections::BTreeSet<Id>,
    bot: Id,
    result: &serde_json::Value,
) -> Result<Vec<Id>, ApiError> {
    let queued = schedule_deleted_bot_boards(context, boards).await;
    if let Err(error) = clear_deleted_channel_target(context, bot).await {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.target_revoke_failed",
            error = %error,
            "a deleted Bot's channel connection could not be revoked"
        );
    }
    // Every background process of the Bot ends with it. The channel frame
    // reaches a connected Computer before its rows disappear; a disconnected
    // one gets the frame on its next reconnect only if the row survived, so
    // the rows are deleted here either way.
    if let Some(cleanup) = background_cleanup(context) {
        cleanup.bot(bot).await;
    }
    context.runs.retire_bot(bot).await;
    // A deleted Bot's folder is removed only when it is empty; a non-empty
    // folder keeps every file and a replay ignores the missing directory.
    if let Some((computer, workspace_dir)) = deleted_bot_workspace(result) {
        remove_deleted_bot_workspace(context, computer, &workspace_dir);
    }
    queued
}

/// The Computer and folder a recorded Bot deletion left to clean up, when the
/// deletion recorded them.
fn deleted_bot_workspace(result: &serde_json::Value) -> Option<(Id, String)> {
    let computer = serde_json::from_value(result.get("workspace_computer")?.clone()).ok()?;
    let workspace_dir = result.get("workspace_dir")?.as_str()?.to_owned();
    Some((computer, workspace_dir))
}

/// Best-effort empty-folder cleanup after one Bot deletion commits.
///
/// A process-local Hosted Computer's folder is removed directly with a
/// non-recursive `remove_dir`; a Local, SSH, or worker-backed Computer gets
/// a `RemoveEmptyBotDir` notice, and its own daemon applies the same path
/// fence. A missing or non-empty folder is left alone.
fn remove_deleted_bot_workspace(context: &CommandContext<'_>, computer: Id, workspace_dir: &str) {
    if !neha::folder::is_safe_bot_folder_name(workspace_dir) {
        return;
    }
    let kind = context
        .state
        .read()
        .ok()
        .and_then(|state| state.computers.get(&computer).map(|view| view.kind.clone()));
    match kind.as_deref() {
        Some("hosted") if !context.hosted.is_worker() => {
            if let Some(local) = context.local_hosted {
                neha_computer::local::remove_empty_bot_dir(
                    &local.workspace_dir(computer),
                    workspace_dir,
                );
            }
        }
        Some(_) => {
            context.links.remove_empty_bot_dir(computer, workspace_dir);
        }
        None => {
            // The Computer row can already be gone; try the live channel first
            // and the process-local sandbox when none answers.
            if !context.links.remove_empty_bot_dir(computer, workspace_dir)
                && let Some(local) = context.local_hosted
            {
                neha_computer::local::remove_empty_bot_dir(
                    &local.workspace_dir(computer),
                    workspace_dir,
                );
            }
        }
    }
}

/// The Boards one recorded Bot deletion scheduled.
///
/// A commit from before the Board set was recorded names none: only the
/// channel target cleanup repeats for it.
fn deleted_bot_boards(result: &serde_json::Value) -> std::collections::BTreeSet<Id> {
    result
        .get("boards")
        .and_then(serde_json::Value::as_array)
        .map(|boards| {
            boards
                .iter()
                .filter_map(|board| serde_json::from_value(board.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Clears every explicit channel target that names one deleted Bot.
///
/// The connection and its sealed token stay: the connection follows the User's
/// Primary Bot again. Deleting the Primary Bot itself needs no per-row write,
/// because following resolves the current Primary Bot slot.
async fn clear_deleted_channel_target(
    context: &CommandContext<'_>,
    bot: Id,
) -> Result<(), neha_record_sql::store::StoreError> {
    if let Some(channels) = context.channels {
        return channels.clear_deleted_target(bot).await;
    }
    let store = context.store.record();
    for row in store.channel_connections().await? {
        if row.target_bot_id != Some(bot) {
            continue;
        }
        store
            .update_channel_settings(row.id, Some(None), None)
            .await?;
    }
    Ok(())
}

impl neha_bot::process_events::BoardTaskSettler for CommandContext<'_> {
    fn settle_thread_tasks<'a>(
        &'a self,
        chat: Id,
        thread: Id,
    ) -> futures_util::future::BoxFuture<'a, Result<(), String>> {
        if let Some(deps) = &self.run_wake {
            let deps = std::sync::Arc::clone(deps);
            return Box::pin(async move {
                let completed = crate::board::settle_thread_tasks(&deps.plane.store, chat, thread)
                    .await
                    .map_err(|error| error.to_string())?;
                if completed {
                    tokio::spawn(crate::commands::command_root(async move {
                        if deps.plane.is_closed() {
                            return;
                        }
                        if let Ok(bots) = deps.plane.host.schedule_container(chat).await {
                            for bot in bots {
                                deps.plane.runs.enqueue_deps(&deps, bot);
                            }
                        }
                    }));
                }
                Ok(())
            });
        }
        neha_bot::ports::BotHost::settle_thread_tasks(self.plane, chat, thread)
    }
}

/// Builds the background-process cleanup handles one command context owns.
///
/// A command handler is Tier 3, so it may name both the command context and
/// `neha-bot`'s process-event layer; this helper keeps the wiring in one
/// place for every cascade entry.
pub(crate) fn background_cleanup<'a>(
    context: &'a CommandContext<'a>,
) -> Option<neha_bot::process_events::Cleanup<'a>> {
    let sessions = std::sync::Arc::clone(&context.processes);
    Some(
        neha_bot::process_events::Cleanup::from_parts(
            context.store,
            context.secrets,
            context.links,
            sessions,
        )
        .with_settler(context),
    )
}

/// Changes who else may use a Bot.
///
/// Only the owner changes it. A request that names the access the Bot already
/// has answers without a record, so sharing again is safe to retry.
pub(crate) async fn bot_sharing(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: BotSharing,
) -> Result<Outcome, ApiError> {
    // Member departure holds this same lock across its roster removal. Keep
    // the named-Member check and the access append on one side of that removal;
    // roles is first in the command plane's lock order.
    let _roles = context.locks.roles().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // A Bot's global access no longer changes Group Grants or ends Group work.
    // The decision lock still orders the read with an Approval answer.
    let _decisions = context.locks.approvals().await;
    let _admit = context.runs.admit(arguments.bot).await;
    let _gate = context.runs.gate(arguments.bot).await;
    let usage = bot_usage_for_caller(context, account.id, arguments.bot).await?;
    let owner_memory_counts = context
        .store
        .reader()
        .owner_memory_counts(account.id)
        .await
        .map_err(store_error)?;
    let (result, access, changed) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot = state
            .owned_bot(arguments.bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?
            .clone();
        if state.primary_bot(account.id) == Some(arguments.bot)
            && arguments.access != BotAccess::OwnerOnly
        {
            return Err(ApiError::invalid_argument("Primary Bot cannot be shared"));
        }
        let access = checked_bot_access(&state, bot.owner, arguments.access)?;
        if access != BotAccess::OwnerOnly && crate::model::personal::uses(&state, &bot) {
            return Err(ApiError::invalid_argument(
                "this Bot uses a Personal Model and cannot be shared; switch it to a Space or Deployment Model first",
            ));
        }
        let changed = bot.access != access;
        let mut result = viewed_bot(
            &state,
            &bot,
            account.id,
            state.primary_bot(account.id),
            usage,
            &owner_memory_counts,
        )?;
        result["access"] = serde_json::to_value(&access).map_err(json_error)?;
        result["user"] = json!(account.id);
        (result, access, changed)
    };
    if !changed {
        // A repeated share is the same answer, and recording it keeps its
        // command id answered by the record rather than by an empty write.
        context
            .store
            .record_command_result(command_id, fingerprint, result.clone())
            .await
            .map_err(store_error)?;
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let drafts = vec![EventDraft::new(
        EventKind::BotAccessChanged,
        Author::User(account.id),
        json!({"bot": arguments.bot, "access": access}),
    )];
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    // A narrowed sharing answer can take away the access one owner's
    // background process depends on. Processes whose owner can no longer act
    // in their Conversation end now; a still-shared owner keeps theirs.
    if let Some(cleanup) = background_cleanup(context) {
        let rows = context
            .store
            .background_processes_for_bot(arguments.bot)
            .await
            .unwrap_or_default();
        let allowed = context.state.read().ok().is_some_and(|state| {
            rows.iter().all(|row| {
                state.reads_conversation(row.chat_id, row.acting_user_id)
                    && state.can_act_in_conversation(row.chat_id, row.bot_id, row.acting_user_id)
            })
        });
        if !allowed {
            let revoked: Vec<_> = {
                let Ok(state) = context.state.read() else {
                    return Ok(Outcome {
                        committed: appended.events.last().map(|event| event.seq),
                        result,
                        queued: Vec::new(),
                        events: appended.events,
                    });
                };
                rows.into_iter()
                    .filter(|row| {
                        !state.reads_conversation(row.chat_id, row.acting_user_id)
                            || !state.can_act_in_conversation(
                                row.chat_id,
                                row.bot_id,
                                row.acting_user_id,
                            )
                    })
                    .collect()
            };
            cleanup.cascade(revoked).await;
        }
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(crate) async fn bot_update(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    update: BotUpdate,
) -> Result<Outcome, ApiError> {
    bot_update_inner(
        context,
        account,
        command_id,
        fingerprint,
        update,
        BotCapabilities::default(),
        None,
        false,
    )
    .await
}

/// Updates a Bot and changes the Plugins and Skills it may use in the same
/// atomic append.
#[allow(clippy::too_many_arguments)]
pub(super) async fn bot_update_with_capabilities(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    update: BotUpdate,
    capabilities: BotCapabilities,
    prepared: &mut PreparedCapabilities,
    approved: bool,
) -> Result<Outcome, ApiError> {
    bot_update_inner(
        context,
        account,
        command_id,
        fingerprint,
        update,
        capabilities,
        Some(prepared),
        approved,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn bot_update_inner(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    update: BotUpdate,
    capabilities: BotCapabilities,
    prepared: Option<&mut PreparedCapabilities>,
    approved: bool,
) -> Result<Outcome, ApiError> {
    // A recorded answer belongs to the caller even if the Bot has since been
    // deleted. Replay it before the live ownership check, as the Primary Bot
    // command does; a foreign caller still cannot read another User's result.
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // Ownership is checked before field validation so a User who does not own
    // the Bot cannot learn which fields its would-be update names.
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .owned_bot(update.bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
    }
    // A management write holds this lock across its authority check and its
    // append. An update that names a Model waits for it so the two cannot
    // interleave.
    let _management = if !context.management_held && update.model.is_some() {
        Some(context.locks.management().await)
    } else {
        None
    };
    let checked = check_update(&update)?;
    checked
        .shape
        .refuse_empty_or_multiple_grant_changes(capabilities.is_requested())?;
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        refuse_computer_access_change(&state, &update, account.id)?;
    }
    // The grant a command adds or removes is applied to the Bot's current
    // access, so two commands that arrive together never lose each other's
    // change. The lock is the one an approval's lasting grant takes, so a
    // decision and an update cannot write the same list twice.
    let _decisions = context.locks.approvals().await;
    // A run start snapshots the Bot's access under its admit lock; take the
    // same lock for the read and the event, so the record's order decides
    // whether a starting run keeps an access this command is removing.
    let _admit = context.runs.admit(update.bot).await;
    // This update takes no gate; the admit-then-assignments order is the one
    // `CommandContext::computer_assignments` states, so the final Computer
    // stays stable through the check.
    let _assignment = context.locks.computer_assignments().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let usage = bot_usage_for_caller(context, account.id, update.bot).await?;
    let deployment = load_deployment_catalog(context.delegated_models()).await;
    let policy = context.store.quota_policy().await.unwrap_or_default();
    let plan = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        plan_update(
            context,
            &state,
            deployment.as_ref(),
            &policy,
            account.id,
            &update,
            &checked,
            usage,
        )?
    };
    // Decide whether this update takes access away before the record commits
    // it: a background process started under the old access must not keep
    // running with rights its owner just revoked.
    let narrowed = access_narrowing_target(context, &update);
    let plan_drafts = plan.drafts(update.bot, account.id);
    let mut result = plan.result;
    let mut drafts = Vec::new();
    let mut secret_writes = Vec::new();
    let mut installed_any = false;
    if let Some(prepared) = prepared {
        let applied = apply_bot_capabilities(
            context,
            account,
            update.bot,
            Some(update.bot),
            &capabilities,
            prepared,
            approved,
        )
        .await?;
        installed_any = applied.installed_any;
        drafts.extend(applied.install_drafts);
        secret_writes.extend(applied.secret_writes);
        if let Some(object) = result.as_object_mut()
            && let Some(fields) = applied.result.as_object()
        {
            for (key, value) in fields {
                object.insert(key.clone(), value.clone());
            }
            object.insert("skills".to_owned(), json!(applied.skills));
            object.insert("mcps".to_owned(), json!(applied.mcps));
        }
        drafts.extend(plan_drafts);
        drafts.extend(applied.component_drafts);
    } else {
        drafts.extend(plan_drafts);
    }
    if drafts.is_empty() {
        // A repeated picture is already the Bot's picture. Record the answer so
        // a retry keeps it without writing an unchanged event.
        context
            .store
            .record_command_result(command_id, fingerprint.clone(), result.clone())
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
    let appended = append_with_secrets(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        secret_writes,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    if installed_any {
        context.mcp_tools.invalidate();
    }
    // A narrowed access ends the Bot's background processes on the Computer
    // whose rights changed. Other Computers keep theirs: their access is a
    // different list in the same record.
    if let Some(target) = narrowed
        && let Some(cleanup) = background_cleanup(context)
    {
        cleanup.bot_on_computer(update.bot, target).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Returns the Computer whose access one update narrows, when it narrows any.
///
/// Only a removal counts: closing full access, dropping a grant, or replacing
/// a list with one that omits a current folder. Adding access leaves running
/// processes alone because their environment only widens.
fn access_narrowing_target(context: &CommandContext<'_>, update: &BotUpdate) -> Option<Id> {
    if update.full_access != Some(false)
        && update.grants.is_none()
        && update.grant_remove.is_none()
        && update.read_grants.is_none()
        && update.read_grant_remove.is_none()
    {
        return None;
    }
    let state = context.state.read().ok()?;
    let bot = state.bots.get(&update.bot)?;
    let target = update.computer.unwrap_or(bot.computer);
    let scoped = bot
        .computer_access
        .get(&target)
        .cloned()
        .unwrap_or_default();
    let style = state
        .computers
        .get(&target)
        .map_or_else(Default::default, |computer| {
            neha_bot::computer_access::computer_path_style(
                computer,
                None,
                context.links.declared_path_style(target),
            )
        });
    let normalized = |grants: &[String]| {
        grants
            .iter()
            .filter_map(|grant| neha::folder::normalize_recorded_for(grant, style).ok())
            .collect::<Vec<_>>()
    };
    let loses = |current: &[String], next: &[String]| {
        let next = normalized(next);
        current.iter().any(|old| {
            !next
                .iter()
                .any(|new| neha::folder::paths_equal(old, new, style))
        })
    };
    let closes_full = update.full_access == Some(false) && scoped.full_access;
    let grants_narrowed = match (&update.grants, &update.grant_remove) {
        (Some(next), _) => loses(&scoped.grants, next),
        (None, Some(_)) => !scoped.grants.is_empty(),
        _ => false,
    };
    let reads_narrowed = match (&update.read_grants, &update.read_grant_remove) {
        (Some(next), _) => loses(&scoped.read_grants, next),
        (None, Some(_)) => !scoped.read_grants.is_empty(),
        _ => false,
    };
    (closes_full || grants_narrowed || reads_narrowed).then_some(target)
}

/// An update whose fields the Space accepts, with the name it trims and the
/// shape of the change it asks for.
struct CheckedUpdate {
    /// The trimmed new name, when the update renames.
    name: Option<String>,
    /// The instructions the update sets, clears, or leaves unchanged.
    instructions: Option<Option<String>>,
    /// The description the update sets, clears, or leaves unchanged.
    description: Option<Option<String>>,
    /// Which parts of the Bot the update changes.
    shape: ChangeShape,
}

/// Which parts of a Bot one update changes.
#[derive(Clone, Copy)]
struct ChangeShape {
    full_access: bool,
    picture: bool,
    /// How many of replace, add, and remove the update names; at most one.
    grant_changes: usize,
    /// The Model or thinking level changes, by choice or by reset.
    selection: bool,
    response_mode: bool,
    renamed: bool,
    instructions: bool,
    description: bool,
}

impl ChangeShape {
    /// Refuses an update that changes nothing, and one that names more than
    /// one grant change at once.
    fn refuse_empty_or_multiple_grant_changes(
        &self,
        capability_change: bool,
    ) -> Result<(), ApiError> {
        if !capability_change
            && !self.full_access
            && !self.picture
            && self.grant_changes == 0
            && !self.selection
            && !self.response_mode
            && !self.renamed
            && !self.instructions
            && !self.description
        {
            return Err(ApiError::invalid_argument("a Bot update needs a change"));
        }
        if self.grant_changes > 1 {
            return Err(ApiError::invalid_argument(
                "a Bot update replaces, adds, or removes grants, not more than one",
            ));
        }
        Ok(())
    }
}

/// Checks and trims the instructions an owner sets on a Bot.
fn check_instructions(instructions: Option<String>) -> Result<Option<String>, ApiError> {
    let Some(text) = instructions else {
        return Ok(None);
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(ApiError::invalid_argument(
            "a Bot's instructions cannot be empty; clear them instead",
        ));
    }
    if text.len() > neha::record::MAX_INSTRUCTIONS_BYTES {
        return Err(ApiError::invalid_argument(format!(
            "a Bot's instructions hold at most {} bytes",
            neha::record::MAX_INSTRUCTIONS_BYTES
        )));
    }
    Ok(Some(text.to_owned()))
}

/// Checks what an update asks for from its fields alone: the owner's answer to
/// full access, the name, and that a reset and a choice are not both named.
fn check_update(update: &BotUpdate) -> Result<CheckedUpdate, ApiError> {
    if let Some(picture) = update.picture {
        picture.validate().map_err(ApiError::invalid_argument)?;
    }
    // Widening access needs the owner's answer at this rule, not just the
    // word "on": a client written before the answer was versioned never sends
    // the version, so it cannot turn full access on. Nothing is recorded.
    if update.full_access == Some(true)
        && update.full_access_consent != Some(FULL_ACCESS_CONSENT_VERSION)
    {
        return Err(ApiError::invalid_argument(format!(
            "turning full access on needs the current answer (version {FULL_ACCESS_CONSENT_VERSION})"
        )));
    }
    // A name is trimmed at the Space, exactly as `bot create` trims one: two
    // clients that send the same name padded differently record one name.
    let name = match update.name.as_deref() {
        Some(name) => {
            let name = name.trim();
            if name.is_empty() {
                return Err(ApiError::invalid_argument("a Bot needs a name"));
            }
            Some(name.to_owned())
        }
        None => None,
    };
    if update.instructions.is_some() && update.clear_instructions {
        return Err(ApiError::invalid_argument(
            "a Bot update sets or clears its instructions, not both",
        ));
    }
    let instructions = if update.clear_instructions {
        Some(None)
    } else if let Some(text) = &update.instructions {
        Some(check_instructions(Some(text.clone()))?)
    } else {
        None
    };
    if update.description.is_some() && update.clear_description {
        return Err(ApiError::invalid_argument(
            "a Bot update sets or clears its description, not both",
        ));
    }
    let description = if update.clear_description {
        Some(None)
    } else if let Some(text) = &update.description {
        Some(crate::commands::check_description(
            Some(text.clone()),
            false,
        )?)
    } else {
        None
    };
    // A reset and a choice answer the same question; taking both would make
    // the result depend on their order, so the Space refuses the request.
    if update.reset_model && update.model.is_some() {
        return Err(ApiError::invalid_argument(
            "a Bot update resets or chooses its Model, not both",
        ));
    }
    if update.reset_thinking && update.thinking.is_some() {
        return Err(ApiError::invalid_argument(
            "a Bot update resets or chooses its thinking level, not both",
        ));
    }
    let shape = ChangeShape {
        full_access: update.full_access.is_some(),
        picture: update.picture.is_some(),
        grant_changes: usize::from(update.grants.is_some())
            + usize::from(update.grant_add.is_some())
            + usize::from(update.grant_remove.is_some())
            + usize::from(update.read_grants.is_some())
            + usize::from(update.read_grant_add.is_some())
            + usize::from(update.read_grant_remove.is_some()),
        selection: update.model.is_some()
            || update.thinking.is_some()
            || update.reset_model
            || update.reset_thinking,
        response_mode: update.response_mode.is_some(),
        renamed: name.is_some(),
        instructions: instructions.is_some(),
        description: description.is_some(),
    };

    Ok(CheckedUpdate {
        name,
        instructions,
        description,
        shape,
    })
}

/// Refuses a file access change for a Bot on a Computer with no file fence.
///
/// A Hosted Computer works only in its Workspace and an SSH Computer runs on a
/// host with no Neha to fence a folder: their owner neither grants it folders
/// nor turns full access on for it. Refuse the update before anything is
/// recorded, so a client written for a Local Computer cannot widen access that
/// does not exist.
fn refuse_computer_access_change(
    state: &State,
    update: &BotUpdate,
    account: Id,
) -> Result<(), ApiError> {
    let bot = state
        .owned_bot(update.bot, account)
        .ok_or_else(|| ApiError::not_found("no such Bot"))?;
    let access_change = update.full_access.is_some()
        || update.grants.is_some()
        || update.grant_add.is_some()
        || update.grant_remove.is_some()
        || update.read_grants.is_some()
        || update.read_grant_add.is_some()
        || update.read_grant_remove.is_some();
    let target = update.computer.unwrap_or(bot.computer);
    let computer = state
        .computers
        .get(&target)
        .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
    if computer.kind != "local" && access_change {
        return Err(ApiError::invalid_argument(
            "file access changes apply only to a Local Computer; a Hosted Computer works only in its working directory, and an SSH Computer serves no granted folders",
        ));
    }
    Ok(())
}

/// What one Bot update will record.
struct BotPlan {
    /// The rename, recorded as its own event.
    renamed: Option<String>,
    /// The `BotUpdated` payload, kept when the update changes more than the
    /// name.
    data: Value,
    /// The Bot as it stands after the update, for the command's result.
    result: Value,
    /// Whether a `BotUpdated` event is owed at all.
    updated: bool,
}

impl BotPlan {
    /// The events the update records: the rename first, then the update.
    fn drafts(&self, bot: Id, account: Id) -> Vec<EventDraft> {
        let mut drafts = Vec::new();
        if let Some(name) = &self.renamed {
            drafts.push(EventDraft::new(
                EventKind::BotRenamed,
                Author::User(account),
                json!({"bot": bot, "name": name}),
            ));
        }
        if self.updated {
            drafts.push(EventDraft::new(
                EventKind::BotUpdated,
                Author::User(account),
                self.data.clone(),
            ));
        }
        drafts
    }
}

/// Plans the update against the Bot as the projection holds it now.
///
/// The caller holds the Bot's admit lock and the State lock, so the Computer
/// read here is the one the Bot will finally be on; capability, path style,
/// normalization, and the write all use that one declaration.
#[allow(clippy::too_many_arguments)]
fn plan_update(
    context: &CommandContext<'_>,
    state: &State,
    deployment: Option<&DeploymentModelCatalog>,
    policy: &neha_record::billing::StoredQuotaPolicy,
    account: Id,
    update: &BotUpdate,
    checked: &CheckedUpdate,
    usage: BotUsage,
) -> Result<BotPlan, ApiError> {
    let mut bot = state
        .owned_bot(update.bot, account)
        .ok_or_else(|| ApiError::not_found("no such Bot"))?
        .clone();
    // An update names one Computer: its Home Computer when absent, or a
    // Computer the owner granted. The fields the command edits are that
    // Computer's, so the Bot's top-level access is re-based on it for the
    // decision and restored before the answer is built.
    let home = bot.computer;
    let target = update.computer.unwrap_or(home);
    if target != home {
        let computer = state
            .computers
            .get(&target)
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if computer.owner != account || !state.has_computer_grant(target, bot.id) {
            return Err(ApiError::invalid_argument(
                "the Bot may not act on that Computer",
            ));
        }
    }
    let scoped = bot
        .computer_access
        .get(&target)
        .cloned()
        .unwrap_or_default();
    bot.full_access = scoped.full_access;
    bot.grants = scoped.grants;
    bot.read_grants = scoped.read_grants;
    let computer = state
        .computers
        .get(&target)
        .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
    let access = context
        .links
        .access_capabilities(computer.id)
        .unwrap_or_else(|| AccessCapabilities::unsupported_for_workspace(&computer.workspace));
    let path_style = neha_bot::computer_access::computer_path_style(
        computer,
        None,
        context.links.declared_path_style(computer.id),
    );
    let grant_changes = checked.shape.grant_changes;
    if update.full_access.is_some() || grant_changes > 0 {
        if computer.kind != "local" {
            return Err(ApiError::invalid_argument(
                "file access changes apply only to a Local Computer; a Hosted Computer works only in its working directory, and an SSH Computer serves no granted folders",
            ));
        }
        if update.full_access == Some(true) && !access.full_access {
            return Err(ApiError::invalid_argument(
                "this Local Computer does not support full access",
            ));
        }
    }
    let replacement = update
        .grants
        .as_ref()
        .map(|grants| {
            grants
                .iter()
                .map(|grant| checked_grant(grant, path_style))
                .collect::<Result<Vec<String>, ApiError>>()
                .map(|grants| normalized_grants_for(&grants, path_style))
        })
        .transpose()?;
    let add = update
        .grant_add
        .as_deref()
        .map(|grant| checked_grant(grant, path_style))
        .transpose()?;
    let remove = update.grant_remove.clone();
    let widening = replacement.as_ref().is_some_and(|wanted| {
        let current = normalized_grants_for(&bot.grants, path_style);
        wanted.iter().any(|grant| {
            !current
                .iter()
                .any(|old| neha::folder::paths_equal(old, grant, path_style))
        })
    }) || add.is_some();
    if widening && !access.grants {
        return Err(ApiError::invalid_argument(
            "this Local Computer does not support granted folders",
        ));
    }
    let grants = if let Some(grants) = replacement {
        Some(grants)
    } else if let Some(add) = add {
        let mut grants = normalized_grants_for(&bot.grants, path_style);
        if grants
            .iter()
            .any(|grant| neha::folder::paths_equal(grant, &add, path_style))
        {
            return Err(ApiError::invalid_argument(format!(
                "the Bot already has a grant for {add}"
            )));
        }
        grants.push(add);
        grants.sort();
        Some(grants)
    } else if let Some(remove) = remove {
        // Revocation first matches the record exactly. It must remain
        // possible after a Space restart, before the Windows daemon has
        // declared its path style again.
        let position = bot
            .grants
            .iter()
            .position(|grant| grant == &remove)
            .or_else(|| {
                let normalized = checked_grant(&remove, path_style).ok()?;
                bot.grants.iter().position(|grant| {
                    neha::folder::normalize_recorded_for(grant, path_style)
                        .is_ok_and(|old| neha::folder::paths_equal(&old, &normalized, path_style))
                })
            })
            .ok_or_else(|| {
                ApiError::invalid_argument(format!("the Bot has no grant for {remove}"))
            })?;
        let mut grants = bot.grants.clone();
        grants.remove(position);
        Some(grants)
    } else {
        None
    };
    // Read-only grants use the same path checks and normalization as write
    // grants. A folder the Bot may write is already readable, so a read-only
    // grant never names one, and the two lists never share a folder.
    let read_replacement = update
        .read_grants
        .as_ref()
        .map(|grants| {
            grants
                .iter()
                .map(|grant| checked_grant(grant, path_style))
                .collect::<Result<Vec<String>, ApiError>>()
                .map(|grants| normalized_grants_for(&grants, path_style))
        })
        .transpose()?;
    let read_add = update
        .read_grant_add
        .as_deref()
        .map(|grant| checked_grant(grant, path_style))
        .transpose()?;
    let read_remove = update.read_grant_remove.clone();
    let read_widening = read_replacement.as_ref().is_some_and(|wanted| {
        let current = normalized_grants_for(&bot.read_grants, path_style);
        wanted.iter().any(|grant| {
            !current
                .iter()
                .any(|old| neha::folder::paths_equal(old, grant, path_style))
        })
    }) || read_add.is_some();
    if read_widening && !access.grants {
        return Err(ApiError::invalid_argument(
            "this Local Computer does not support granted folders",
        ));
    }
    let read_grants = if let Some(grants) = read_replacement {
        Some(grants)
    } else if let Some(add) = read_add {
        let mut grants = normalized_grants_for(&bot.read_grants, path_style);
        if grants
            .iter()
            .any(|grant| neha::folder::paths_equal(grant, &add, path_style))
        {
            return Err(ApiError::invalid_argument(format!(
                "the Bot already has a read-only grant for {add}"
            )));
        }
        grants.push(add);
        grants.sort();
        Some(grants)
    } else if let Some(remove) = read_remove {
        let position = bot
            .read_grants
            .iter()
            .position(|grant| grant == &remove)
            .or_else(|| {
                let normalized = checked_grant(&remove, path_style).ok()?;
                bot.read_grants.iter().position(|grant| {
                    neha::folder::normalize_recorded_for(grant, path_style)
                        .is_ok_and(|old| neha::folder::paths_equal(&old, &normalized, path_style))
                })
            })
            .ok_or_else(|| {
                ApiError::invalid_argument(format!("the Bot has no read-only grant for {remove}"))
            })?;
        let mut grants = bot.read_grants.clone();
        grants.remove(position);
        Some(grants)
    } else {
        None
    };
    if let Some(grants) = &grants {
        bot.grants = grants.clone();
    }
    if let Some(read_grants) = &read_grants {
        bot.read_grants = read_grants.clone();
    }
    if let Some(conflict) = bot.grants.iter().find(|grant| {
        bot.read_grants
            .iter()
            .any(|read| neha::folder::paths_equal(read, grant, path_style))
    }) {
        return Err(ApiError::invalid_argument(format!(
            "the Bot cannot both write and only read {conflict}"
        )));
    }
    let mut data = json!({"bot": update.bot});
    if let Some(full_access) = update.full_access {
        bot.full_access = full_access;
        data["full_access"] = json!(full_access);
        if full_access {
            // Full access takes the machine user's rights; the record
            // keeps the owner's answer that allowed it, so an older record
            // can never widen access on replay.
            data["full_access_version"] = json!(FULL_ACCESS_CONSENT_VERSION);
        }
    }
    if let Some(grants) = grants {
        data["grants"] = json!(grants);
    }
    if let Some(read_grants) = read_grants {
        data["read_grants"] = json!(read_grants);
    }
    if let Some(picture) = update.picture
        && Some(picture) != bot.picture
    {
        bot.picture = Some(picture);
        data["picture"] = json!(picture);
    }
    if update.reset_model {
        bot.model = None;
        bot.model_name = None;
        data["reset_model"] = json!(true);
    }
    let bot_is_private = state.bot_is_private(&bot);
    let mut model = bot.model;
    if let Some(selected) = update.model {
        let view = resolve_selectable_model(
            state,
            deployment,
            account,
            bot_is_private,
            selected,
            "the selected Model does not exist",
        )?;
        bot.model_name = Some(view.name);
        bot.model = Some(selected);
        model = Some(selected);
        data["model"] = json!(selected);
    }
    if update.reset_thinking {
        bot.thinking = None;
        data["reset_thinking"] = json!(true);
    } else if let Some(level) = update.thinking {
        if let Some(selected) = model
            && let Some(view) = lookup_model_view(state, deployment, selected)
        {
            check_thinking_capability(view, level)?;
        }
        bot.thinking = Some(level);
        data["thinking"] = json!(level);
    } else if update.model.is_some()
        && let Some(level) = bot.thinking
        && let Some(selected) = model
        && let Some(view) = lookup_model_view(state, deployment, selected)
    {
        // Selecting another Model keeps the Bot's own level only when the
        // new Model accepts it.
        check_thinking_capability(view, level)?;
    }
    if let Some(response_mode) = update.response_mode {
        bot.response_mode = response_mode;
        data["response_mode"] = json!(response_mode);
    }
    if let Some(instructions) = &checked.instructions {
        match instructions {
            Some(text) => {
                bot.instructions = Some(text.clone());
                data["instructions"] = json!(text);
            }
            None => {
                bot.instructions = None;
                data["clear_instructions"] = json!(true);
            }
        }
    }
    if let Some(description) = &checked.description {
        match description {
            Some(text) => {
                bot.description = Some(text.clone());
                data["description"] = json!(text);
            }
            None => {
                bot.description = None;
                data["clear_description"] = json!(true);
            }
        }
    }
    let mut renamed = None;
    if let Some(name) = &checked.name {
        bot.name = name.clone();
        renamed = Some(name.clone());
    }
    // A Bot must leave this command in a combination its next run can
    // start with. A reset hands it the Space's default Model, which may not
    // exist, may lose its Provider, or may not call tools; either way the
    // final Model is checked as a run would use it, then the level the Bot
    // keeps is checked against that Model.
    if checked.shape.selection {
        let effective = bot
            .model
            .or_else(|| effective_space_default_model_id(state, policy, deployment));
        if let Some(selected) = effective {
            let view = resolve_selectable_model(
                state,
                deployment,
                account,
                bot_is_private,
                selected,
                "the Bot's Model does not exist",
            )?;
            if let Some(level) = bot.thinking {
                if !view.thinks {
                    return Err(ApiError::invalid_argument(
                        "the Model the Bot would use cannot think, but the Bot keeps its thinking level; reset the thinking level too (--reset-thinking)",
                    ));
                }
                if !view.accepted_thinking().contains(&level) {
                    return Err(ApiError::invalid_argument(
                        "the Model the Bot would use does not accept its thinking level; reset the thinking level too (--reset-thinking)",
                    ));
                }
            }
        }
    }
    // Record which Computer the update changed, and put the Bot's top-level
    // fields back to its Home Computer's entry: a reader that knows only the
    // Home access must not read the granted Computer's grants as its own.
    if target != home {
        bot.computer_access.insert(
            target,
            neha_record::state::ComputerAccess {
                full_access: bot.full_access,
                grants: bot.grants.clone(),
                read_grants: bot.read_grants.clone(),
            },
        );
        let home_access = bot.computer_access.get(&home).cloned().unwrap_or_default();
        bot.full_access = home_access.full_access;
        bot.grants = home_access.grants;
        bot.read_grants = home_access.read_grants;
        data["computer"] = json!(target);
    }
    bot.usage = usage;
    bot.granted_computers = state.granted_computers(bot.id);
    bot.access = bot
        .access
        .clone()
        .normalized(|user| state.users.contains_key(&user));
    let visible_folder = workspace_folder_visible(state, bot.computer);
    let mut result = serde_json::to_value(bot).map_err(json_error)?;
    result["user"] = json!(account);
    if !visible_folder && let Some(object) = result.as_object_mut() {
        object.remove("workspace_dir");
    }
    let updated = data.as_object().is_some_and(|data| data.len() > 1);
    Ok(BotPlan {
        renamed,
        data,
        result,
        updated,
    })
}

/// Lists the Bots the account may use, in projection order.
pub(crate) async fn bot_list(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let now = context.expiry.clock().now();
    let mut usages = context
        .store
        .reader()
        .bot_usages(now)
        .await
        .map_err(store_error)?;
    neha_record::billing::fill_bot_usage_costs(context.store, account.id, None, now, &mut usages)
        .await;
    let owner_memory_counts = context
        .store
        .reader()
        .owner_memory_counts(account.id)
        .await
        .map_err(store_error)?;
    read(context.state, |state| {
        let primary = state.primary_bot(account.id);
        let bots: Vec<Value> = state
            .bots
            .values()
            .filter(|bot| bot.access.allows(bot.owner, account.id))
            .map(|bot| {
                viewed_bot(
                    state,
                    bot,
                    account.id,
                    primary,
                    usages.get(&bot.id).copied().unwrap_or_default(),
                    &owner_memory_counts,
                )
            })
            .collect::<Result<_, ApiError>>()?;
        Ok(Value::Array(bots))
    })
}

/// Reads one Bot with its Computer and the caller's Chat.
pub(crate) async fn bot_show(
    context: &CommandContext<'_>,
    account: &Account,
    bot: Id,
) -> Result<Outcome, ApiError> {
    let usage = bot_usage_for_caller(context, account.id, bot).await?;
    let owner_memory_counts = context
        .store
        .reader()
        .owner_memory_counts(account.id)
        .await
        .map_err(store_error)?;
    read(context.state, |state| {
        let bot = state
            .can_use_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let computer = state
            .computers
            .get(&bot.computer)
            .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
        let chat = state
            .chat_with(bot.id, account.id)
            .map(|chat| {
                let mut chat = chat.clone();
                chat.background = Some(state.background_for_chat(chat.id, Some(account.id)));
                chat
            })
            .map(serde_json::to_value)
            .transpose()
            .map_err(json_error)?;
        let primary = state.primary_bot(account.id);
        let mut computer = viewed_computer_for(
            computer,
            context.runtime,
            context.links,
            context.ssh,
            context.worker,
            context.compute_meter(),
            bot.owner,
            account.id,
        );
        crate::commands::computers::fill_computer_roster(state, &mut computer, account.id);
        Ok(json!({
            "bot": viewed_bot(
                state,
                bot,
                account.id,
                primary,
                usage,
                &owner_memory_counts,
            )?,
            "computer": computer,
            "chat": chat,
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::fixtures::TestSpace;
    use neha::error::ErrorCode;
    use neha::surface::{BotComputer, BotCreate, BotUpdate};
    use serde_json::json;

    /// A Space with an active Model beside every disabled selection a Bot
    /// could try to take.
    struct DisabledSelections {
        space: TestSpace,
        owner: Account,
        active: Id,
        enabled_beside_paused: Id,
        disabled_provider_model: Id,
        disabled_model: Id,
        foreign_personal_model: Id,
    }

    /// Seeds one active Provider, one paused Provider, one paused Model, and
    /// another User's Personal Model.
    async fn space_with_disabled_selections() -> DisabledSelections {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let active_provider = Id::new();
        let active = Id::new();
        let paused_provider = Id::new();
        let disabled_provider_model = Id::new();
        let mixed_provider = Id::new();
        let enabled_beside_paused = Id::new();
        let disabled_model = Id::new();
        let foreign_owner = Id::new();
        let foreign_provider = Id::new();
        let foreign_personal_model = Id::new();
        space
            .record(
                Id::new(),
                "disabled-selections",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ProviderAdded,
                        Author::User(owner),
                        json!({
                            "provider": active_provider,
                            "protocol": "chat_completions",
                            "base_url": "http://127.0.0.1:9/v1",
                            "models": [{
                                "id": active,
                                "name": "active",
                                "context_limit": 1000,
                                "max_output": 100,
                                "reads_images": false,
                                "thinks": false,
                                "thinking_levels": [],
                            }],
                            "default_model": active,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ProviderAdded,
                        Author::User(owner),
                        json!({
                            "provider": paused_provider,
                            "protocol": "chat_completions",
                            "base_url": "http://127.0.0.1:10/v1",
                            "models": [{
                                "id": disabled_provider_model,
                                "name": "paused-provider-model",
                                "context_limit": 1000,
                                "max_output": 100,
                                "reads_images": false,
                                "thinks": false,
                                "thinking_levels": [],
                            }],
                            "default_model": null,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ProviderUpdated,
                        Author::User(owner),
                        json!({"provider": paused_provider, "enabled": false}),
                    ),
                    EventDraft::new(
                        EventKind::ProviderAdded,
                        Author::User(owner),
                        json!({
                            "provider": mixed_provider,
                            "protocol": "chat_completions",
                            "base_url": "http://127.0.0.1:11/v1",
                            "models": [
                                {
                                    "id": enabled_beside_paused,
                                    "name": "enabled-beside-paused",
                                    "context_limit": 1000,
                                    "max_output": 100,
                                    "reads_images": false,
                                    "thinks": false,
                                    "thinking_levels": [],
                                },
                                {
                                    "id": disabled_model,
                                    "name": "paused-model",
                                    "context_limit": 1000,
                                    "max_output": 100,
                                    "reads_images": false,
                                    "thinks": false,
                                    "thinking_levels": [],
                                    "overrides": {"enabled": false},
                                }
                            ],
                            "default_model": null,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ProviderAdded,
                        Author::User(foreign_owner),
                        json!({
                            "provider": foreign_provider,
                            "protocol": "chat_completions",
                            "base_url": "http://127.0.0.1:12/v1",
                            "owner": foreign_owner,
                            "models": [{
                                "id": foreign_personal_model,
                                "name": "foreign-personal",
                                "context_limit": 1000,
                                "max_output": 100,
                                "reads_images": false,
                                "thinks": false,
                                "thinking_levels": [],
                            }],
                            "default_model": null,
                        }),
                    ),
                ],
                json!({}),
            )
            .await;

        DisabledSelections {
            space,
            owner: Account {
                id: owner,
                display_name: "Ada".to_owned(),
                is_admin: true,
                role: neha::role::Role::Owner,
            },
            active,
            enabled_beside_paused,
            disabled_provider_model,
            disabled_model,
            foreign_personal_model,
        }
    }

    async fn create_bot(
        space: &TestSpace,
        account: &Account,
        model: Option<Id>,
        fingerprint: &str,
    ) -> Result<Outcome, ApiError> {
        bot_create(
            &space.context(),
            account,
            Id::new(),
            fingerprint.to_owned(),
            BotCreate {
                description: None,
                name: "Scout".to_owned(),
                computer: Some(BotComputer::Hosted),
                thinking: None,
                model,
                picture: None,
                instructions: None,
            },
        )
        .await
    }

    /// A Bot update that names no change yet.
    fn empty_update(bot: Id) -> BotUpdate {
        BotUpdate {
            description: None,
            clear_description: false,
            bot,
            name: None,
            picture: None,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: None,
            reset_model: false,
            reset_thinking: false,
            response_mode: None,
            instructions: None,
            clear_instructions: false,
            computer: None,
        }
    }

    fn model_update(bot: Id, model: Id) -> BotUpdate {
        BotUpdate {
            model: Some(model),
            ..empty_update(bot)
        }
    }

    #[tokio::test]
    async fn bot_create_refuses_a_disabled_provider_or_model() {
        let selections = space_with_disabled_selections().await;

        let error = create_bot(
            &selections.space,
            &selections.owner,
            Some(selections.disabled_provider_model),
            "create:paused-provider",
        )
        .await
        .err()
        .expect("a paused Provider cannot be selected");
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert!(
            error.message().contains("Provider is disabled"),
            "the refusal names the paused Provider: {error}"
        );

        let error = create_bot(
            &selections.space,
            &selections.owner,
            Some(selections.disabled_model),
            "create:paused-model",
        )
        .await
        .err()
        .expect("a paused Model cannot be selected");
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert!(
            error.message().contains("Model is disabled"),
            "the refusal names the paused Model: {error}"
        );

        // The owner check still hides another User's Personal Provider before
        // its pause state is even read.
        let error = create_bot(
            &selections.space,
            &selections.owner,
            Some(selections.foreign_personal_model),
            "create:foreign-personal",
        )
        .await
        .err()
        .expect("another User's Personal Model stays hidden");
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert_eq!(error.message(), "the selected Model does not exist");
    }

    #[tokio::test]
    async fn bot_update_refuses_a_disabled_provider_or_model() {
        let selections = space_with_disabled_selections().await;
        let created = create_bot(
            &selections.space,
            &selections.owner,
            Some(selections.active),
            "create:active",
        )
        .await
        .unwrap();
        let bot: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();

        for (model, refused) in [
            (selections.disabled_provider_model, "Provider is disabled"),
            (selections.disabled_model, "Model is disabled"),
        ] {
            let error = bot_update(
                &selections.space.context(),
                &selections.owner,
                Id::new(),
                "update:disabled".to_owned(),
                model_update(bot, model),
            )
            .await
            .err()
            .expect("a disabled selection is refused");
            assert_eq!(error.code(), ErrorCode::InvalidArgument);
            assert!(
                error.message().contains(refused),
                "the refusal is {refused:?}: {error}"
            );
            assert_eq!(
                selections.space.plane.state.read().unwrap().bots[&bot].model,
                Some(selections.active),
                "a refused update keeps the Bot's Model"
            );
        }

        // An enabled Model beside the paused one stays selectable.
        let updated = bot_update(
            &selections.space.context(),
            &selections.owner,
            Id::new(),
            "update:enabled".to_owned(),
            model_update(bot, selections.enabled_beside_paused),
        )
        .await
        .unwrap();
        assert_eq!(
            updated.result["model"],
            json!(selections.enabled_beside_paused)
        );
    }

    /// A Space where one owner has two Bots, so it has a Primary Bot and
    /// another.
    async fn space_with_two_owned_bots() -> (DisabledSelections, Id, Id) {
        let selections = space_with_disabled_selections().await;
        let mut bots = Vec::new();
        for fingerprint in ["create:first", "create:second"] {
            let created = create_bot(
                &selections.space,
                &selections.owner,
                Some(selections.active),
                fingerprint,
            )
            .await
            .unwrap();
            bots.push(serde_json::from_value::<Id>(created.result["bot"]["id"].clone()).unwrap());
        }
        let second = bots.pop().expect("the second Bot");
        let first = bots.pop().expect("the first Bot");
        (selections, first, second)
    }

    #[tokio::test]
    async fn only_the_primary_bot_manages_even_when_a_historical_record_says_so() {
        let (selections, first, second) = space_with_two_owned_bots().await;
        let primary = selections
            .space
            .plane
            .state
            .read()
            .unwrap()
            .primary_bot(selections.owner.id)
            .expect("an owner with a Bot has a Primary Bot");
        let other = if primary == first { second } else { first };

        // A record written before the capability moved to the Primary Bot can
        // still say `manage_bots: true` for another Bot. Replay keeps the
        // field, but it cannot make that Bot a manager.
        selections
            .space
            .record(
                Id::new(),
                "historical-manage-bots",
                vec![EventDraft::new(
                    EventKind::BotUpdated,
                    Author::User(selections.owner.id),
                    json!({"bot": other, "manage_bots": true}),
                )],
                json!({}),
            )
            .await;

        let state = selections.space.plane.state.read().unwrap();
        assert!(
            state.bots[&other].manage_bots,
            "the historical field still replays"
        );
        assert!(!state.bots[&primary].manage_bots);
        assert!(!state.manages_space(other, selections.owner.id));
        assert!(state.manages_space(primary, selections.owner.id));
    }

    async fn primary_space(
        existing_computer: bool,
    ) -> (
        TestSpace,
        Account,
        Option<Id>,
        std::path::PathBuf,
        std::path::PathBuf,
    ) {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let model = Id::new();
        let legacy = space.home.root().join("legacy-workspace");
        let mut drafts = vec![EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        )];
        if existing_computer {
            drafts.push(EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": legacy,
                    "name": "Space Computer",
                    "sharing": "shared",
                    "space": true,
                }),
            ));
        }
        drafts.push(EventDraft::new(
            EventKind::ProviderAdded,
            Author::User(owner),
            json!({
                "provider": Id::new(),
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:9/v1",
                "models": [{
                    "id": model,
                    "name": "model",
                    "context_limit": 1000,
                    "max_output": 100,
                    "reads_images": false,
                    "thinks": false,
                    "thinking_levels": [],
                }],
                "default_model": model,
            }),
        ));
        space
            .record(Id::new(), "primary-setup", drafts, json!({}))
            .await;
        if existing_computer {
            std::fs::create_dir_all(&legacy).unwrap();
            let derived = space
                .plane
                .local_hosted
                .as_ref()
                .expect("the test Space has a local sandbox root")
                .workspace_dir(computer);
            std::fs::create_dir_all(&derived).unwrap();
            space
                .plane
                .runtime
                .lock()
                .unwrap()
                .insert_hosted_workspace(computer, derived.clone());
        }
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let derived = space
            .plane
            .local_hosted
            .as_ref()
            .expect("the test Space has a local sandbox root")
            .workspace_dir(computer);
        (
            space,
            account,
            existing_computer.then_some(computer),
            derived,
            legacy,
        )
    }

    async fn assert_reset_and_delete_use_runtime_root(
        space: &TestSpace,
        account: &Account,
        computer: Id,
        bot: Id,
        derived: &std::path::Path,
        legacy: &std::path::Path,
    ) {
        let context = space.context();
        std::fs::write(derived.join("reset-me"), "derived").unwrap();
        std::fs::write(legacy.join("keep-me"), "legacy").unwrap();
        crate::commands::computer_reset(&context, account, Id::new(), "reset".to_owned(), computer)
            .await
            .unwrap();
        assert!(!derived.join("reset-me").exists());
        assert!(legacy.join("keep-me").exists());

        let primary = space
            .plane
            .state
            .read()
            .unwrap()
            .primary_bot(account.id)
            .expect("the owner has a Primary Bot");
        assert_ne!(
            primary, bot,
            "the helper deletes a non-Primary Bot on the Computer"
        );
        bot_delete(&context, account, Id::new(), "delete-bot".to_owned(), bot)
            .await
            .unwrap();
        // Departure cleanup still removes the Primary Bot so the Computer can
        // be recycled.
        bot_delete_inner(
            &context,
            account,
            Id::new(),
            "delete-primary-bot".to_owned(),
            primary,
            None,
        )
        .await
        .unwrap();
        std::fs::write(derived.join("delete-me"), "derived").unwrap();
        std::fs::write(legacy.join("keep-me-too"), "legacy").unwrap();
        crate::commands::computer_delete_for_member_leave(
            &context,
            account,
            Id::new(),
            "delete-computer".to_owned(),
            computer,
        )
        .await
        .unwrap();
        assert!(!derived.exists());
        assert!(legacy.join("keep-me-too").exists());
        assert!(
            space
                .plane
                .runtime
                .lock()
                .unwrap()
                .hosted_workspace(computer)
                .is_none()
        );
    }

    #[tokio::test]
    async fn primary_offer_keeps_the_runtime_root_of_an_existing_legacy_computer() {
        let (space, account, computer, derived, legacy) = primary_space(true).await;
        let computer = computer.expect("the existing Space Computer");
        let context = space.context();
        let outcome = ensure_primary_bot(&context, &account)
            .await
            .unwrap()
            .expect("the Owner receives the primary Bot");

        assert_eq!(
            outcome.result["computer"]["workspace"],
            derived.to_string_lossy().as_ref()
        );
        assert_eq!(
            space
                .plane
                .runtime
                .lock()
                .unwrap()
                .hosted_workspace(computer),
            Some(&derived)
        );
        assert_eq!(
            space.plane.state.read().unwrap().computers[&computer].workspace,
            legacy.to_string_lossy(),
            "Hot keeps the N-1 record value"
        );
        assert_eq!(
            viewed_computer(
                &space.plane.state.read().unwrap().computers[&computer],
                &space.plane.runtime,
                &space.plane.links,
                &space.plane.ssh,
                None,
                None,
            )
            .workspace,
            derived.to_string_lossy()
        );

        let bot: Id = serde_json::from_value(outcome.result["bot"]["id"].clone()).unwrap();
        assert_eq!(
            space.plane.state.read().unwrap().primary_bot(account.id),
            Some(bot)
        );
        let removed =
            create_named_bot(&space, &account, computer, "Scout", "legacy-runtime-helper").await;
        let removed: Id = serde_json::from_value(removed.result["bot"]["id"].clone()).unwrap();
        assert_reset_and_delete_use_runtime_root(
            &space, &account, computer, removed, &derived, &legacy,
        )
        .await;
    }

    #[tokio::test]
    async fn primary_offer_fills_the_runtime_root_for_a_new_computer() {
        let (space, account, computer, _, _) = primary_space(false).await;
        assert!(computer.is_none());
        let context = space.context();
        let outcome = ensure_primary_bot(&context, &account)
            .await
            .unwrap()
            .expect("the Owner receives the primary Bot");
        let computer: Id =
            serde_json::from_value(outcome.result["computer"]["id"].clone()).unwrap();
        let derived = space
            .plane
            .local_hosted
            .as_ref()
            .expect("the test Space has a local sandbox root")
            .workspace_dir(computer);

        assert_eq!(
            space
                .plane
                .runtime
                .lock()
                .unwrap()
                .hosted_workspace(computer),
            Some(&derived)
        );
        assert_eq!(
            outcome.result["computer"]["workspace"],
            derived.to_string_lossy().as_ref()
        );
        assert_eq!(
            space.plane.state.read().unwrap().computers[&computer].workspace,
            derived.to_string_lossy()
        );
    }

    #[tokio::test]
    async fn bot_create_heals_a_missing_runtime_root_for_an_existing_legacy_computer() {
        let (space, account, computer, derived, legacy) = primary_space(true).await;
        let computer = computer.expect("the existing Space Computer");
        let context = space.context();
        // Give the owner their Primary Bot first, so the Bot under test is a
        // non-Primary Bot the owner may delete.
        let primary = ensure_primary_bot(&context, &account)
            .await
            .unwrap()
            .expect("the Owner receives the primary Bot");
        let primary_id: Id = serde_json::from_value(primary.result["bot"]["id"].clone()).unwrap();
        space
            .plane
            .runtime
            .lock()
            .unwrap()
            .remove_hosted_workspace(computer);
        let outcome = bot_create(
            &context,
            &account,
            Id::new(),
            "create-bot".to_owned(),
            neha::surface::BotCreate {
                description: None,
                name: "Scout".to_owned(),
                computer: Some(neha::surface::BotComputer::Id(computer)),
                thinking: None,
                model: None,
                picture: None,
                instructions: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(
            outcome.result["computer"]["workspace"],
            derived.to_string_lossy().as_ref()
        );
        assert_eq!(
            space
                .plane
                .runtime
                .lock()
                .unwrap()
                .hosted_workspace(computer),
            Some(&derived)
        );
        assert_eq!(
            space.plane.state.read().unwrap().computers[&computer].workspace,
            legacy.to_string_lossy()
        );
        let bot: Id = serde_json::from_value(outcome.result["bot"]["id"].clone()).unwrap();
        assert_ne!(bot, primary_id, "the healing Bot is not Primary");
        assert_reset_and_delete_use_runtime_root(
            &space, &account, computer, bot, &derived, &legacy,
        )
        .await;
    }

    #[tokio::test]
    async fn a_failed_bot_create_rolls_back_its_new_computer_runtime_workspace() {
        let (space, account, _, _, _) = primary_space(false).await;
        space.plane.store.refuse_next_append_matching_for_test("");

        let result = bot_create(
            &space.context(),
            &account,
            Id::new(),
            "create-bot".to_owned(),
            neha::surface::BotCreate {
                description: None,
                name: "Scout".to_owned(),
                computer: Some(neha::surface::BotComputer::Hosted),
                thinking: None,
                model: None,
                picture: None,
                instructions: None,
            },
        )
        .await;

        assert!(result.is_err());
        assert!(
            space
                .plane
                .runtime
                .lock()
                .unwrap()
                .hosted_workspaces
                .is_empty()
        );
        assert!(space.plane.state.read().unwrap().computers.is_empty());
    }

    #[tokio::test]
    async fn a_failed_primary_offer_rolls_back_its_new_computer_runtime_workspace() {
        let (space, account, _, _, _) = primary_space(false).await;
        space
            .plane
            .store
            .refuse_next_append_matching_for_test("primary_bot_init:");

        let result = ensure_primary_bot(&space.context(), &account).await;

        assert!(result.is_err());
        assert!(
            space
                .plane
                .runtime
                .lock()
                .unwrap()
                .hosted_workspaces
                .is_empty()
        );
        assert!(space.plane.state.read().unwrap().computers.is_empty());
    }

    #[tokio::test]
    async fn primary_offer_records_the_owners_machine_without_a_hosted_sandbox() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "join-owner".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };

        // Simulate macOS / Windows / a host with no Hosted sandbox or worker.
        let context = space.context_without_hosted_backend();

        // The Owner's Chat starts on this machine even before a daemon pairs:
        // the Computer record exists, and its tools answer offline.
        let outcome = ensure_primary_bot(&context, &account)
            .await
            .unwrap()
            .expect("the Owner receives Neha on this machine");
        let computer: Id =
            serde_json::from_value(outcome.result["bot"]["computer"].clone()).unwrap();
        assert_eq!(outcome.result["bot"]["name"], "Neha");
        assert_eq!(outcome.result["computer"]["kind"], json!("local"));
        assert_eq!(outcome.result["computer"]["space"], json!(true));
        assert_eq!(outcome.result["computer"]["online"], json!(false));
        assert_eq!(
            outcome.result["bot"]["workspace_dir"],
            json!("Neha"),
            "the first Bot's folder is named after it, not its identifier"
        );
        let bot: Id = serde_json::from_value(outcome.result["bot"]["id"].clone()).unwrap();
        {
            let state = space.plane.state.read().unwrap();
            assert_eq!(state.computers.len(), 1);
            assert!(state.computers[&computer].space);
            assert_eq!(state.primary_bot(owner), Some(bot));
            assert!(state.primary_bot_initialized(owner));
            assert_eq!(
                state.bots[&bot].workspace_dir.as_deref(),
                Some("Neha"),
                "the BotCreated event locks the folder"
            );
            assert!(state.used_bot_workspace_dirs.contains("neha"));
        }

        // A later Bot named Neha never inherits the first Bot's folder.
        let second = create_named_bot(&space, &account, computer, "Neha", "second-neha").await;
        let second_id: Id = serde_json::from_value(second.result["bot"]["id"].clone()).unwrap();
        let suffix = &second_id.to_string()[second_id.to_string().len() - 4..];
        assert_eq!(
            second.result["bot"]["workspace_dir"],
            json!(format!("Neha-{suffix}"))
        );
    }

    #[tokio::test]
    async fn primary_offer_prefers_a_paired_local_computer_without_a_hosted_sandbox() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "join-owner".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let context = space.context_without_hosted_backend();

        // A machine already paired through a code or an earlier ticket stays
        // the default; the offer must not record a second, offline Computer.
        let local = Id::new();
        space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "pair-local".to_owned(),
                vec![EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": local,
                        "owner": owner,
                        "kind": "local",
                        "workspace": "",
                        "name": "MacBook",
                        "sharing": "shared",
                        "space": false,
                    }),
                )],
            ))
            .await
            .unwrap();

        let outcome = ensure_primary_bot(&context, &account)
            .await
            .unwrap()
            .expect("the Owner receives Neha on the paired Local Computer");
        assert_eq!(outcome.result["bot"]["name"], "Neha");
        assert_eq!(outcome.result["bot"]["computer"], json!(local));
        assert!(outcome.result["bot"]["model"].is_null());
        assert_eq!(space.plane.state.read().unwrap().computers.len(), 1);
    }

    #[tokio::test]
    async fn a_member_without_a_computer_gets_no_default_machine() {
        let space = TestSpace::open().await;
        let member = Id::new();
        space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "join-member".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Bo", "is_admin": false}),
                )],
            ))
            .await
            .unwrap();
        let account = Account {
            id: member,
            display_name: "Bo".to_owned(),
            is_admin: false,
            role: neha::role::Role::Member,
        };
        let context = space.context_without_hosted_backend();

        // Naming this machine as a Member's Computer would be false: their
        // machine is elsewhere, and only they can pair it.
        assert!(ensure_primary_bot(&context, &account).await.is_err());
        let state = space.plane.state.read().unwrap();
        assert!(state.computers.is_empty());
        assert!(!state.primary_bot_initialized(member));
    }

    #[tokio::test]
    async fn primary_offer_is_unconditional_and_never_marks_manage_bots() {
        let (space, account, _, _, _) = primary_space(false).await;
        space
            .record(
                Id::new(),
                "historical-welcome-bot-off",
                vec![EventDraft::new(
                    EventKind::SpaceUpdated,
                    Author::User(account.id),
                    json!({"welcome_bot": false, "standing_work_paused": false}),
                )],
                json!({}),
            )
            .await;

        let outcome = ensure_primary_bot(&space.context(), &account)
            .await
            .unwrap()
            .expect("the member receives Neha despite the historical setting");
        let bot: Id = serde_json::from_value(outcome.result["bot"]["id"].clone()).unwrap();
        assert_eq!(outcome.result["bot"]["name"], json!("Neha"));
        assert_eq!(outcome.result["bot"]["manage_bots"], json!(false));
        let state = space.plane.state.read().unwrap();
        assert!(!state.bots[&bot].manage_bots);
        assert_eq!(state.primary_bot(account.id), Some(bot));
        assert!(state.primary_bot_initialized(account.id));
        assert!(state.manages_space(bot, account.id));
        assert_eq!(state.bots.len(), 1);
        assert_eq!(state.computers.len(), 1);
    }

    #[tokio::test]
    async fn a_legacy_zero_bot_user_restores_one_primary_bot_through_the_restore_command() {
        let (space, account, _, _, _) = primary_space(false).await;
        let context = space.context();
        let first = ensure_primary_bot(&context, &account)
            .await
            .unwrap()
            .expect("the initial offer");
        let first_bot: Id = serde_json::from_value(first.result["bot"]["id"].clone()).unwrap();

        // A historical record deleted the offered Bot before the Primary Bot
        // became permanent.
        space
            .record(
                Id::new(),
                "historical-primary-delete",
                vec![EventDraft::new(
                    EventKind::BotDeleted,
                    Author::User(account.id),
                    json!({"bot": first_bot, "deleted_by": account.id, "groups": []}),
                )],
                json!({}),
            )
            .await;
        {
            let state = space.plane.state.read().unwrap();
            assert!(state.primary_bot_initialized(account.id));
            assert_eq!(state.primary_bot(account.id), None);
            assert!(state.bots.is_empty());
        }

        // Two concurrent handshakes restore through the deterministic restore
        // command and create exactly one Bot.
        let (first_restore, second_restore) = tokio::join!(
            ensure_primary_bot(&context, &account),
            ensure_primary_bot(&context, &account),
        );
        let first_restore = first_restore.unwrap();
        let second_restore = second_restore.unwrap();
        assert_eq!(
            usize::from(first_restore.is_some()) + usize::from(second_restore.is_some()),
            1,
            "one concurrent handshake records the restore"
        );
        let restored = first_restore
            .or(second_restore)
            .expect("the restore happened");
        assert_eq!(restored.result["bot"]["name"], json!("Neha"));
        assert_eq!(restored.result["bot"]["manage_bots"], json!(false));
        let restored_bot: Id =
            serde_json::from_value(restored.result["bot"]["id"].clone()).unwrap();
        assert_ne!(restored_bot, first_bot);
        {
            let state = space.plane.state.read().unwrap();
            assert_eq!(state.primary_bot(account.id), Some(restored_bot));
            assert!(state.primary_bot_initialized(account.id));
            assert_eq!(state.bots.len(), 1);
            assert!(!state.bots[&restored_bot].manage_bots);
        }
        let events = space
            .plane
            .store
            .events_from(neha::seq::Seq::ZERO, 100_000)
            .await
            .unwrap()
            .events;
        let restore_events: Vec<_> = events
            .iter()
            .filter(|event| event.command == Some(primary_bot_restore_command(account.id)))
            .collect();
        assert_eq!(
            restore_events.len(),
            3,
            "the restore records BotCreated, ChatCreated, and UserPrimaryBotSet"
        );
        assert_eq!(
            restore_events
                .iter()
                .filter(|event| event.kind == EventKind::UserPrimaryBotSet)
                .count(),
            1
        );

        // A repeated handshake creates nothing more.
        assert!(
            ensure_primary_bot(&context, &account)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(space.plane.state.read().unwrap().bots.len(), 1);
    }

    #[tokio::test]
    async fn a_rejoined_member_whose_offer_receipt_survives_receives_a_primary_bot() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let member = Id::new();
        space
            .record(
                Id::new(),
                "join-owner-and-member",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member),
                        json!({"display_name": "Bo", "is_admin": false}),
                    ),
                ],
                json!({}),
            )
            .await;
        let context = space.context();
        let account = Account {
            id: member,
            display_name: "Bo".to_owned(),
            is_admin: false,
            role: neha::role::Role::Member,
        };
        let first = ensure_primary_bot(&context, &account)
            .await
            .unwrap()
            .expect("the member receives Neha");
        let first_bot: Id = serde_json::from_value(first.result["bot"]["id"].clone()).unwrap();

        // The member's departure removes the Bot and clears the initialized
        // flag, while the deterministic offer command receipt stays recorded.
        space
            .record(
                Id::new(),
                "leave-deletes-bot",
                vec![EventDraft::new(
                    EventKind::BotDeleted,
                    Author::User(member),
                    json!({"bot": first_bot, "deleted_by": member, "groups": []}),
                )],
                json!({}),
            )
            .await;
        space
            .record(
                Id::new(),
                "member-leaves",
                vec![EventDraft::new(
                    EventKind::UserRemoved,
                    Author::User(member),
                    json!({"user": member, "owner": owner}),
                )],
                json!({}),
            )
            .await;
        {
            let state = space.plane.state.read().unwrap();
            assert!(state.primary_bot(member).is_none());
            assert!(!state.primary_bot_initialized(member));
        }

        space
            .record(
                Id::new(),
                "member-rejoins",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Bo", "is_admin": false}),
                )],
                json!({}),
            )
            .await;
        let rejoined = ensure_primary_bot(&context, &account)
            .await
            .unwrap()
            .expect("the rejoined member receives a fresh Neha");
        let rejoined_bot: Id =
            serde_json::from_value(rejoined.result["bot"]["id"].clone()).unwrap();
        assert_ne!(rejoined_bot, first_bot);
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.primary_bot(member), Some(rejoined_bot));
        assert_eq!(state.bots.len(), 1);
        assert_eq!(state.bots[&rejoined_bot].name, "Neha");
    }

    #[tokio::test]
    async fn the_primary_bot_cannot_be_deleted_but_other_bots_can() {
        let (space, account, computer, _, _) = primary_space(true).await;
        let computer = computer.expect("the existing Space Computer");
        let context = space.context();
        let outcome = ensure_primary_bot(&context, &account)
            .await
            .unwrap()
            .expect("the primary Bot");
        let primary: Id = serde_json::from_value(outcome.result["bot"]["id"].clone()).unwrap();
        let created = create_named_bot(&space, &account, computer, "Scout", "delete-other").await;
        let other: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();

        let error = bot_delete(
            &context,
            &account,
            Id::new(),
            "delete-primary".to_owned(),
            primary,
        )
        .await
        .err()
        .expect("the Primary Bot cannot be deleted");
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert_eq!(error.message(), "Primary Bot cannot be deleted");
        {
            let state = space.plane.state.read().unwrap();
            assert!(state.bots.contains_key(&primary));
            assert_eq!(state.primary_bot(account.id), Some(primary));
        }

        bot_delete(
            &context,
            &account,
            Id::new(),
            "delete-other".to_owned(),
            other,
        )
        .await
        .unwrap();
        let state = space.plane.state.read().unwrap();
        assert!(state.bots.contains_key(&primary));
        assert!(!state.bots.contains_key(&other));
    }

    #[tokio::test]
    async fn the_primary_bot_cannot_be_shared_but_a_historical_share_can_be_reclaimed() {
        let (space, account, computer, _, _) = primary_space(true).await;
        let computer = computer.expect("the existing Space Computer");
        let context = space.context();
        let outcome = ensure_primary_bot(&context, &account)
            .await
            .unwrap()
            .expect("the primary Bot");
        let primary: Id = serde_json::from_value(outcome.result["bot"]["id"].clone()).unwrap();
        let created = create_named_bot(&space, &account, computer, "Scout", "share-other").await;
        let other: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
        let member = Id::new();
        space
            .record(
                Id::new(),
                "add-member",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Bo", "is_admin": false}),
                )],
                json!({}),
            )
            .await;

        for access in [
            BotAccess::Everyone,
            BotAccess::Named {
                users: vec![member],
            },
        ] {
            let error = bot_sharing(
                &context,
                &account,
                Id::new(),
                "share-primary".to_owned(),
                BotSharing {
                    bot: primary,
                    access,
                },
            )
            .await
            .err()
            .expect("the Primary Bot cannot be shared");
            assert_eq!(error.code(), ErrorCode::InvalidArgument);
            assert_eq!(error.message(), "Primary Bot cannot be shared");
        }
        assert_eq!(
            space.plane.state.read().unwrap().bots[&primary].access,
            BotAccess::OwnerOnly
        );

        // A historical record already shared the Primary Bot: replay accepts
        // it, and the owner may take it back to OwnerOnly.
        space
            .record(
                Id::new(),
                "historical-primary-share",
                vec![EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(account.id),
                    json!({"bot": primary, "access": {"kind": "named", "users": [member]}}),
                )],
                json!({}),
            )
            .await;
        assert_eq!(
            space.plane.state.read().unwrap().bots[&primary].access,
            BotAccess::Named {
                users: vec![member]
            }
        );
        let reclaimed = bot_sharing(
            &context,
            &account,
            Id::new(),
            "reclaim-primary".to_owned(),
            BotSharing {
                bot: primary,
                access: BotAccess::OwnerOnly,
            },
        )
        .await
        .unwrap();
        assert_eq!(reclaimed.result["access"], json!({"kind": "owner_only"}));
        {
            let state = space.plane.state.read().unwrap();
            assert_eq!(state.bots[&primary].access, BotAccess::OwnerOnly);
            assert_eq!(state.primary_bot(account.id), Some(primary));
        }

        // Another Bot still shares normally.
        let shared = bot_sharing(
            &context,
            &account,
            Id::new(),
            "share-other".to_owned(),
            BotSharing {
                bot: other,
                access: BotAccess::Everyone,
            },
        )
        .await
        .unwrap();
        assert_eq!(shared.result["access"], json!({"kind": "everyone"}));
    }

    #[tokio::test]
    async fn bot_sharing_serializes_with_member_removal_and_reads_hide_legacy_departed_users() {
        let (space, owner, computer, _, _) = primary_space(true).await;
        let computer = computer.expect("the existing Space Computer");
        let context = space.context();
        ensure_primary_bot(&context, &owner)
            .await
            .unwrap()
            .expect("the owner has a Primary Bot");
        let shared = create_named_bot(&space, &owner, computer, "Shared", "race-shared").await;
        let shared: Id = serde_json::from_value(shared.result["bot"]["id"].clone()).unwrap();
        let last = create_named_bot(&space, &owner, computer, "Last", "race-last").await;
        let last: Id = serde_json::from_value(last.result["bot"]["id"].clone()).unwrap();
        let departing = Id::new();
        let survivor = Account {
            id: Id::new(),
            display_name: "Bo".to_owned(),
            is_admin: false,
            role: neha::role::Role::Member,
        };
        space
            .record(
                Id::new(),
                "race-members",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(departing),
                        json!({"display_name": "Leaving", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(survivor.id),
                        json!({"display_name": "Bo", "is_admin": false}),
                    ),
                ],
                json!({}),
            )
            .await;

        let command = Id::new();
        let fingerprint = "race-initial-share".to_owned();
        // Hold the next lock so the share pauses after taking roles. Checking
        // roles here is deterministic and does not depend on SQLite's first poll.
        let _approvals = context.locks.approvals().await;
        let mut initial = Box::pin(crate::commands::command_root(bot_sharing(
            &context,
            &owner,
            command,
            fingerprint.clone(),
            BotSharing {
                bot: shared,
                access: BotAccess::Named {
                    users: vec![survivor.id, owner.id, departing, survivor.id],
                },
            },
        )));
        assert!(
            futures_util::poll!(&mut initial).is_pending(),
            "the held approvals lock pauses the share"
        );
        let mut roles = Box::pin(context.locks.roles());
        assert!(
            futures_util::poll!(&mut roles).is_pending(),
            "the share already holds roles before it waits for approvals"
        );
        drop(roles);
        drop(_approvals);
        let initial = initial.await.unwrap();
        let mut expected_users = vec![departing, survivor.id];
        expected_users.sort_by_key(|user| user.to_string());
        assert_eq!(initial.result["access"]["users"], json!(expected_users));
        let replayed = bot_sharing(
            &context,
            &owner,
            command,
            fingerprint,
            BotSharing {
                bot: shared,
                access: BotAccess::Named {
                    users: vec![survivor.id, owner.id, departing, survivor.id],
                },
            },
        )
        .await
        .unwrap();
        assert_eq!(replayed.result, initial.result, "a retry keeps its receipt");
        assert!(
            replayed.events.is_empty(),
            "a retry appends no second share"
        );
        bot_sharing(
            &context,
            &owner,
            Id::new(),
            "race-last-share".to_owned(),
            BotSharing {
                bot: last,
                access: BotAccess::Named {
                    users: vec![departing],
                },
            },
        )
        .await
        .unwrap();

        // Hold the exact lock member_leave takes across UserRemoved. The share
        // must wait here, then recheck the roster after the departure commits.
        let _roles = context.locks.roles().await;
        let mut waiting = Box::pin(crate::commands::command_root(bot_sharing(
            &context,
            &owner,
            Id::new(),
            "race-after-leave".to_owned(),
            BotSharing {
                bot: shared,
                access: BotAccess::Named {
                    users: vec![departing, survivor.id],
                },
            },
        )));
        assert!(
            futures_util::poll!(&mut waiting).is_pending(),
            "sharing cannot read the roster while departure holds roles"
        );
        space
            .record(
                Id::new(),
                "race-member-leaves",
                vec![EventDraft::new(
                    EventKind::UserRemoved,
                    Author::User(departing),
                    json!({"user": departing, "owner": owner.id}),
                )],
                json!({}),
            )
            .await;
        drop(_roles);
        let error = waiting
            .await
            .err()
            .expect("the departed User cannot be added");
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert!(error.message().contains(&departing.to_string()));
        {
            let state = space.plane.state.read().unwrap();
            assert_eq!(
                state.bots[&shared].access,
                BotAccess::Named {
                    users: vec![survivor.id]
                }
            );
            assert_eq!(state.bots[&last].access, BotAccess::OwnerOnly);
        }

        // Simulate projection rows written before UserRemoved cleaned Named
        // access. No migration rebuilds them, so every read must normalize.
        {
            let mut state = space.plane.state.write().unwrap();
            state.bots.get_mut(&shared).unwrap().access = BotAccess::Named {
                users: vec![departing, survivor.id],
            };
            state.bots.get_mut(&last).unwrap().access = BotAccess::Named {
                users: vec![departing],
            };
        }
        let listed = bot_list(&context, &owner).await.unwrap();
        let owner_entry = |bot: Id| {
            listed
                .result
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["id"] == json!(bot))
                .expect("the owner lists the Bot")
                .clone()
        };
        assert_eq!(
            owner_entry(shared)["access"],
            json!({"kind": "named", "users": [survivor.id]})
        );
        assert_eq!(owner_entry(last)["access"], json!({"kind": "owner_only"}));
        let shown = bot_show(&context, &owner, shared).await.unwrap();
        assert_eq!(
            shown.result["bot"]["access"],
            json!({"kind": "named", "users": [survivor.id]})
        );
        let survivor_list = bot_list(&context, &survivor).await.unwrap();
        assert_eq!(survivor_list.result.as_array().unwrap().len(), 1);
        assert_eq!(survivor_list.result[0]["id"], json!(shared));
        assert_eq!(
            survivor_list.result[0]["access"],
            json!({"kind": "named", "users": [survivor.id]})
        );
        let survivor_shown = bot_show(&context, &survivor, shared).await.unwrap();
        assert_eq!(
            survivor_shown.result["bot"]["access"],
            json!({"kind": "named", "users": [survivor.id]})
        );
        assert!(
            bot_show(&context, &survivor, last)
                .await
                .is_err_and(|error| error.code() == ErrorCode::NotFound)
        );
        let updated = bot_update(
            &context,
            &owner,
            Id::new(),
            "legacy-access-update".to_owned(),
            BotUpdate {
                name: Some("Renamed".to_owned()),
                ..empty_update(shared)
            },
        )
        .await
        .unwrap();
        assert_eq!(
            updated.result["access"],
            json!({"kind": "named", "users": [survivor.id]})
        );
        let target = Id::new();
        space
            .record(
                Id::new(),
                "legacy-move-target",
                vec![EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": target,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": space
                            .home
                            .root()
                            .join("legacy-move-target")
                            .to_string_lossy()
                            .into_owned(),
                        "name": "Move Target",
                        "sharing": "shared",
                        "space": true,
                    }),
                )],
                json!({}),
            )
            .await;
        let moved = bot_move(
            &context,
            &owner,
            Id::new(),
            "legacy-access-move".to_owned(),
            last,
            target,
        )
        .await
        .unwrap();
        assert_eq!(moved.result["bot"]["access"], json!({"kind": "owner_only"}));
        assert!(
            space.plane.state.read().unwrap().bots[&shared]
                .access
                .named()
                .contains(&departing),
            "the read normalization does not pretend to migrate the projection"
        );
    }

    #[tokio::test]
    async fn bot_create_without_a_computer_prefers_a_paired_local_computer_without_a_hosted_sandbox()
     {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let local = Id::new();
        space
            .record(
                Id::new(),
                "paired-local-owner",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": local,
                            "owner": owner,
                            "kind": "local",
                            "workspace": "",
                            "name": "MacBook",
                            "sharing": "shared",
                            "space": false,
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let context = space.context_without_hosted_backend();

        let created = bot_create(
            &context,
            &account,
            Id::new(),
            "create-paired-local".to_owned(),
            BotCreate {
                description: None,
                name: "Scout".to_owned(),
                computer: None,
                thinking: None,
                model: None,
                picture: None,
                instructions: None,
            },
        )
        .await
        .unwrap();
        let bot: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
        assert_eq!(created.result["bot"]["computer"], json!(local));
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.computers.len(), 1);
        assert_eq!(state.computers[&local].kind, "local");
        assert_eq!(state.bots[&bot].computer, local);
    }

    #[tokio::test]
    async fn a_non_default_hosted_computer_tracks_assignment_for_archive() {
        use neha_record_sql::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let now = neha::time::Timestamp::now().as_microseconds();
        space
            .record(
                Id::new(),
                "archive-assignment-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": format!("workspaces/{computer}"),
                            "name": "Desktop",
                            "sharing": "shared",
                            "space": false,
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        ensure_primary_bot(&space.context(), &account)
            .await
            .unwrap()
            .expect("the owner has a Primary Bot");
        space.plane.store.set_workspace_archive_idle_days(7);
        space.plane.store.set_workspace_archive_enabled(true);
        space
            .plane
            .store
            .upsert_workspace_archive(WorkspaceArchiveRow {
                computer_id: computer,
                state: WorkspaceArchiveState::Active,
                last_awake_at: now - 10 * 86_400_000_000,
                unassigned_since: Some(now - 10 * 86_400_000_000),
                archive_generation: 0,
                object_key: None,
                sha256: None,
                bytes: None,
                updated_at: now - 10 * 86_400_000_000,
            })
            .await
            .unwrap();

        let created = bot_create(
            &space.context(),
            &account,
            Id::new(),
            "archive-assignment-create".to_owned(),
            BotCreate {
                description: None,
                name: "Scout".to_owned(),
                computer: Some(BotComputer::Id(computer)),
                thinking: None,
                model: None,
                picture: None,
                instructions: None,
            },
        )
        .await
        .unwrap();
        let bot: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
        let row = space
            .plane
            .store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            row.unassigned_since, None,
            "assigning a Bot clears the accelerated archive deadline"
        );

        bot_delete(
            &space.context(),
            &account,
            Id::new(),
            "archive-assignment-delete".to_owned(),
            bot,
        )
        .await
        .unwrap();
        let row = space
            .plane
            .store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        assert!(
            row.unassigned_since.is_some_and(|at| at > now),
            "removing the last Bot records when the Computer became unassigned"
        );
    }

    async fn create_named_bot(
        space: &TestSpace,
        account: &Account,
        computer: Id,
        name: &str,
        fingerprint: &str,
    ) -> Outcome {
        bot_create(
            &space.context(),
            account,
            Id::new(),
            fingerprint.to_owned(),
            BotCreate {
                name: name.to_owned(),
                computer: Some(BotComputer::Id(computer)),
                thinking: None,
                model: None,
                picture: None,
                instructions: None,
                description: None,
            },
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn bot_create_locks_a_unique_workspace_folder_that_renaming_and_moving_keep() {
        let (space, account, computer, _, _) = primary_space(true).await;
        let computer = computer.expect("the existing Space Computer");
        let context = space.context();
        let first = create_named_bot(&space, &account, computer, "Scout", "folder-first").await;
        let first_id: Id = serde_json::from_value(first.result["bot"]["id"].clone()).unwrap();
        assert_eq!(first.result["bot"]["workspace_dir"], json!("Scout"));
        assert_eq!(
            space.plane.state.read().unwrap().bots[&first_id]
                .workspace_dir
                .as_deref(),
            Some("Scout")
        );

        // A second Bot with the same name never shares the first one's folder.
        let second = create_named_bot(&space, &account, computer, "Scout", "folder-second").await;
        let second_id: Id = serde_json::from_value(second.result["bot"]["id"].clone()).unwrap();
        let folder = second.result["bot"]["workspace_dir"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(folder, "Scout");
        assert!(folder.starts_with("Scout-"), "{folder}");
        assert!(neha::folder::is_safe_bot_folder_name(&folder), "{folder}");
        assert_eq!(
            space.plane.state.read().unwrap().bots[&second_id]
                .workspace_dir
                .as_deref(),
            Some(folder.as_str())
        );

        // A rename keeps the locked folder.
        let renamed = bot_update(
            &context,
            &account,
            Id::new(),
            "folder-rename".to_owned(),
            BotUpdate {
                name: Some("Renamed".to_owned()),
                ..empty_update(first_id)
            },
        )
        .await
        .unwrap();
        assert_eq!(renamed.result["name"], json!("Renamed"));
        assert_eq!(renamed.result["workspace_dir"], json!("Scout"));

        // A move to another Computer keeps the locked folder.
        let created_computer = crate::commands::computers::computer_create(
            &context,
            &account,
            Id::new(),
            "folder-target".to_owned(),
            neha::surface::ComputerCreate {
                name: "Target".to_owned(),
                sharing: neha::record::ComputerSharing::Exclusive,
            },
        )
        .await
        .unwrap();
        let target: Id = serde_json::from_value(created_computer.result["id"].clone()).unwrap();
        let moved = bot_move(
            &context,
            &account,
            Id::new(),
            "folder-move".to_owned(),
            first_id,
            target,
        )
        .await
        .unwrap();
        assert_eq!(moved.result["bot"]["workspace_dir"], json!("Scout"));
        assert_eq!(
            space.plane.state.read().unwrap().bots[&first_id]
                .workspace_dir
                .as_deref(),
            Some("Scout")
        );
    }

    #[tokio::test]
    async fn a_deleted_bots_folder_stays_taken_for_a_new_bot() {
        let (space, account, computer, _, _) = primary_space(true).await;
        let computer = computer.expect("the existing Space Computer");
        let context = space.context();
        // Give the owner a Primary Bot so the deleted Bot is not Primary.
        ensure_primary_bot(&context, &account)
            .await
            .unwrap()
            .expect("the owner has a Primary Bot");
        let first = create_named_bot(&space, &account, computer, "Scout", "tombstone-first").await;
        let first_id: Id = serde_json::from_value(first.result["bot"]["id"].clone()).unwrap();
        assert_eq!(first.result["bot"]["workspace_dir"], json!("Scout"));
        bot_delete(
            &context,
            &account,
            Id::new(),
            "tombstone-delete".to_owned(),
            first_id,
        )
        .await
        .unwrap();

        // The deleted Bot's folder may still hold its files, so a new Bot
        // named Scout takes a suffixed folder instead of inheriting them.
        let second =
            create_named_bot(&space, &account, computer, "Scout", "tombstone-second").await;
        let second_id: Id = serde_json::from_value(second.result["bot"]["id"].clone()).unwrap();
        let suffix = &second_id.to_string()[second_id.to_string().len() - 4..];
        assert_eq!(
            second.result["bot"]["workspace_dir"],
            json!(format!("Scout-{suffix}"))
        );
    }

    #[tokio::test]
    async fn a_shared_reader_never_sees_the_bots_workspace_folder() {
        let (space, account, computer, _, _) = primary_space(true).await;
        let computer = computer.expect("the existing Space Computer");
        let created = create_named_bot(&space, &account, computer, "Scout", "folder-reader").await;
        let bot_id: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
        let state = space.plane.state.read().unwrap();
        let bot = state.bots[&bot_id].clone();
        let owner_view = viewed_bot(
            &state,
            &bot,
            account.id,
            None,
            BotUsage::default(),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(owner_view["workspace_dir"], json!("Scout"));
        let other = Id::new();
        let shared_view = viewed_bot(
            &state,
            &bot,
            other,
            None,
            BotUsage::default(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(
            shared_view.get("workspace_dir").is_none(),
            "another reader never sees the folder: {shared_view}"
        );
        assert_eq!(owner_view["owner_memory_count"], json!(0));
        assert_eq!(owner_view["uses_personal_model"], json!(false));
        assert!(shared_view.get("owner_memory_count").is_none());
        assert!(shared_view.get("uses_personal_model").is_none());
    }
    #[tokio::test]
    async fn an_ssh_computer_never_shows_a_local_locked_folder() {
        let (space, _account, computer, ..) = primary_space(true).await;
        let computer = computer.expect("the existing Space Computer");
        let view = space.plane.state.read().unwrap().computers[&computer].clone();

        let mut hosted = State::default();
        hosted.computers.insert(computer, view.clone());
        assert!(workspace_folder_visible(&hosted, computer));

        let mut ssh = view;
        ssh.kind = "ssh".to_owned();
        let mut state = State::default();
        state.computers.insert(computer, ssh);
        assert!(
            !workspace_folder_visible(&state, computer),
            "an SSH Computer has no readable local folder to advertise"
        );
    }

    /// A Local Computer serves the Bot's locked folder name in bot views.
    #[tokio::test]
    async fn a_local_computers_bot_views_name_the_locked_folder() {
        let space = TestSpace::open().await;
        let account = Account {
            id: Id::new(),
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let computer = Id::new();
        space
            .record(
                Id::new(),
                "local-bot-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(account.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(account.id),
                        json!({
                            "computer": computer,
                            "owner": account.id,
                            "kind": "local",
                            "workspace": "/home/ada/Neha",
                            "name": "Laptop",
                            "sharing": "shared",
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let links = crate::computer_link::ComputerLinks::new();
        let (frames, outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
        links.connect(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
        );
        drop(outgoing);
        let mut context = space.context();
        context.links = &links;
        let created = bot_create(
            &context,
            &account,
            Id::new(),
            "local-bot".to_owned(),
            BotCreate {
                name: "Scout".to_owned(),
                computer: Some(BotComputer::Id(computer)),
                thinking: None,
                model: None,
                picture: None,
                instructions: None,
                description: None,
            },
        )
        .await
        .unwrap();
        let bot_id: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
        assert_eq!(
            created.result["bot"]["workspace_dir"],
            json!("Scout"),
            "the create answer names the locked folder: {}",
            created.result["bot"]
        );
        let event = created
            .events
            .iter()
            .find(|event| event.kind == EventKind::BotCreated)
            .expect("the create records BotCreated");
        assert_eq!(event.data["workspace_dir"], json!("Scout"));
        assert_eq!(
            space.plane.state.read().unwrap().bots[&bot_id]
                .workspace_dir
                .as_deref(),
            Some("Scout")
        );

        let shown = bot_show(&context, &account, bot_id).await.unwrap();
        assert_eq!(shown.result["bot"]["workspace_dir"], json!("Scout"));
        let listed = bot_list(&context, &account).await.unwrap();
        assert_eq!(listed.result[0]["workspace_dir"], json!("Scout"));
        let renamed = bot_update(
            &context,
            &account,
            Id::new(),
            "local-bot-rename".to_owned(),
            BotUpdate {
                name: Some("Renamed".to_owned()),
                ..empty_update(bot_id)
            },
        )
        .await
        .unwrap();
        assert_eq!(renamed.result["workspace_dir"], json!("Scout"));
    }

    #[tokio::test]
    async fn deleting_a_channel_target_clears_it_and_keeps_the_connection_and_secret() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let primary = Id::new();
        let other = Id::new();
        let third = Id::new();
        let now = crate::channel::now_micros();
        let mut drafts = vec![EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        )];
        for (bot, name, chat) in [
            (primary, "Primary", Id::new()),
            (other, "Other", Id::new()),
            (third, "Third", Id::new()),
        ] {
            let computer = Id::new();
            drafts.push(EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": format!("/tmp/{name}"),
                }),
            ));
            drafts.push(EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": name,
                    "computer": computer,
                    "chat": chat,
                }),
            ));
            drafts.push(EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat": chat, "owner": owner, "bot": bot}),
            ));
        }
        drafts.push(EventDraft::new(
            EventKind::UserPrimaryBotSet,
            Author::User(owner),
            json!({"user": owner, "bot": primary}),
        ));
        space
            .record(Id::new(), "channel-target-bots", drafts, json!({}))
            .await;

        let connection = Id::new();
        let secret = crate::channel::secret_name(connection);
        space
            .plane
            .secrets
            .put_named_secret(&secret, b"token")
            .await
            .unwrap();
        space
            .plane
            .store
            .record()
            .save_channel_connection(neha_record_sql::store::StoredChannelConnection {
                id: connection,
                user_id: owner,
                channel_kind: "weixin".to_owned(),
                target_bot_id: Some(other),
                external_bot_id: "bot@external.example".to_owned(),
                external_user_id: "user@external.example".to_owned(),
                base_url: "http://127.0.0.1:1".to_owned(),
                sync_cursor: String::new(),
                last_context_token: String::new(),
                last_inbound_at: Some(now),
                sync_mode: "smart".to_owned(),
                status: "active".to_owned(),
                token_generation: 1,
                paused_until: None,
                last_error: None,
                poller_pod_id: None,
                poller_lease_until: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        let channels = crate::channel::Channels::open_with_enabled(
            space.plane.store.record(),
            std::sync::Arc::clone(&space.plane.secrets),
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;
        let mut context = space.context();
        context.channels = Some(&channels);

        // Deleting the explicit target clears the target, keeping the row and
        // its sealed token as a connection following the Primary Bot.
        bot_delete(
            &context,
            &account,
            Id::new(),
            "channel-target-delete".to_owned(),
            other,
        )
        .await
        .unwrap();
        let rows = space
            .plane
            .store
            .record()
            .channel_connections()
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "the channel connection survives its target");
        assert_eq!(
            rows[0].target_bot_id, None,
            "the explicit target is cleared"
        );
        assert_eq!(
            space
                .plane
                .secrets
                .get_named_secret(&secret)
                .await
                .unwrap()
                .as_deref(),
            Some("token"),
            "the sealed token survives"
        );
        let cached = channels
            .connection(connection)
            .expect("the live connection survives");
        assert_eq!(cached.target_bot_id, None);
        assert!(cached.follows_primary());
        {
            let state = space.state.read().unwrap();
            assert_eq!(cached.target_bot(&state), Some(primary));
        }

        // An owner's delete refuses the Primary Bot.
        let refused = bot_delete(
            &context,
            &account,
            Id::new(),
            "primary-target-delete".to_owned(),
            primary,
        )
        .await
        .err()
        .expect("the Primary Bot cannot be deleted");
        assert_eq!(refused.code(), ErrorCode::InvalidArgument);
        assert_eq!(refused.message(), "Primary Bot cannot be deleted");

        // Departure cleanup deletes the Primary Bot without a row write: the
        // same connection follows the next Primary Bot.
        bot_delete_inner(
            &context,
            &account,
            Id::new(),
            "primary-leave-delete".to_owned(),
            primary,
            None,
        )
        .await
        .unwrap();
        let rows = space
            .plane
            .store
            .record()
            .channel_connections()
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].target_bot_id, None);
        assert!(
            space
                .plane
                .secrets
                .get_named_secret(&secret)
                .await
                .unwrap()
                .is_some(),
            "the sealed token still survives"
        );
        let cached = channels
            .connection(connection)
            .expect("the connection stays live");
        let state = space.state.read().unwrap();
        assert_eq!(
            cached.target_bot(&state),
            Some(third),
            "the connection follows the next Primary Bot"
        );
    }
    #[test]
    fn deletion_drafts_keep_the_planned_order_and_fields() {
        let account = Id::new();
        let bot = Id::new();
        let task = Id::new();
        let owner = Id::new();
        let other_task = Id::new();
        let group = Id::new();
        let board = Id::new();
        let claimant = Id::new();
        let page = Id::new();
        let computer = Id::new();
        let notice_work = Id::new();
        let run_draft = EventDraft::new(
            EventKind::RunFinished,
            Author::User(account),
            json!({"run": Id::new()}),
        );
        let resumed_draft = EventDraft::new(
            EventKind::RunResumed,
            Author::Bot(bot),
            json!({"run": Id::new()}),
        );
        let notice_draft = EventDraft::new(
            EventKind::StandingWorkStopped,
            Author::Bot(bot),
            json!({"work": notice_work}),
        );
        let plan = BotDeletePlan {
            member_groups: vec![group],
            tombstone_groups: vec![group],
            deleted_bot_pages: vec![page],
            archived_pages: vec![page],
            bound_tasks: vec![(task, group, Id::new(), owner)],
            assigned_tasks: vec![(other_task, group)],
            board_grants: vec![board],
            board_claimants: vec![(board, vec![claimant])],
            scheduled_boards: [board].into_iter().collect(),
            run_drafts: vec![run_draft],
            notice_drafts: vec![vec![notice_draft]],
        };
        let control = crate::screens::EndedControl {
            computer,
            session: "session-1".to_owned(),
            controller: account,
        };

        let drafts =
            build_bot_delete_drafts(account, bot, &plan, Some(&control), vec![resumed_draft])
                .unwrap();

        let kinds: Vec<EventKind> = drafts.iter().map(|draft| draft.kind).collect();
        assert_eq!(
            kinds,
            vec![
                EventKind::TaskStateChanged,
                EventKind::TaskUpdated,
                EventKind::RunFinished,
                EventKind::GroupGrantRevoked,
                EventKind::BoardGrantRevoked,
                EventKind::BoardUpdated,
                EventKind::PageArchived,
                EventKind::ScreenControl,
                EventKind::RunResumed,
                EventKind::BotDeleted,
                EventKind::StandingWorkStopped,
            ]
        );
        assert_eq!(drafts[0].data["task"], json!(task));
        assert_eq!(drafts[0].data["by"], json!(owner));
        assert_eq!(drafts[1].data["task"], json!(other_task));
        assert_eq!(drafts[1].data["assignee"], Value::Null);
        assert_eq!(drafts[3].data["group"], json!(group));
        assert_eq!(drafts[4].data["board"], json!(board));
        assert_eq!(drafts[5].data["claimants"], json!([claimant]));
        assert_eq!(drafts[6].data["page"], json!(page));
        assert_eq!(drafts[7].data["action"], json!("released"));
        assert_eq!(drafts[9].data["bot"], json!(bot));
        assert_eq!(drafts[9].data["groups"], json!([group]));
        assert_eq!(drafts[10].data["work"], json!(notice_work));
    }

    #[test]
    fn deletion_drafts_omit_a_control_release_without_a_held_screen() {
        let account = Id::new();
        let bot = Id::new();
        let plan = BotDeletePlan {
            member_groups: Vec::new(),
            tombstone_groups: Vec::new(),
            deleted_bot_pages: Vec::new(),
            archived_pages: Vec::new(),
            bound_tasks: Vec::new(),
            assigned_tasks: Vec::new(),
            board_grants: Vec::new(),
            board_claimants: Vec::new(),
            scheduled_boards: std::collections::BTreeSet::new(),
            run_drafts: Vec::new(),
            notice_drafts: Vec::new(),
        };

        let drafts = build_bot_delete_drafts(account, bot, &plan, None, Vec::new()).unwrap();

        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].kind, EventKind::BotDeleted);
        assert_eq!(
            drafts[0].data,
            json!({"bot": bot, "deleted_by": account, "groups": []})
        );
    }

    struct PersonalFixture {
        space: TestSpace,
        owner: Account,
        other: Account,
        model: Id,
        bot: Id,
        chat: Id,
    }

    /// A Space with a Personal Model and one Bot using it in a 1:1 Chat.
    async fn personal_fixture() -> PersonalFixture {
        let space = TestSpace::open().await;
        let (owner_id, other_id, computer, provider, model, bot, chat) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        space
            .record(
                Id::new(),
                "personal-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner_id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(other_id),
                        json!({"display_name": "Bo", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner_id),
                        json!({
                            "computer": computer,
                            "owner": owner_id,
                            "kind": "local",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ProviderAdded,
                        Author::User(owner_id),
                        json!({
                            "provider": provider,
                            "protocol": "chat_completions",
                            "base_url": "http://127.0.0.1:9/v1",
                            "owner": owner_id,
                            "models": [{
                                "id": model,
                                "name": "mine",
                                "context_limit": 1000,
                                "max_output": 100,
                                "reads_images": false,
                                "thinks": false,
                                "thinking_levels": [],
                            }],
                            "default_model": null,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner_id),
                        json!({
                            "bot": bot,
                            "owner": owner_id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                            "model": model,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner_id),
                        json!({"chat": chat, "owner": owner_id, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        space
            .plane
            .secrets
            .store_provider_key(provider, "sk-personal")
            .await
            .unwrap();
        PersonalFixture {
            space,
            owner: Account {
                id: owner_id,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Owner,
                is_admin: true,
            },
            other: Account {
                id: other_id,
                display_name: "Bo".to_owned(),
                role: neha::role::Role::Member,
                is_admin: false,
            },
            model,
            bot,
            chat,
        }
    }

    #[tokio::test]
    async fn owner_bot_view_counts_owner_memories_and_reports_personal_model() {
        let fixture = personal_fixture().await;
        let (owner, bot) = (fixture.owner.id, fixture.bot);
        let group = Id::new();
        let (m1, m2, m3, m4) = (Id::new(), Id::new(), Id::new(), Id::new());
        let memory = |memory: Id,
                      kind: &str,
                      scope: &str,
                      scope_id: Option<Id>,
                      author: Id,
                      author_bot: bool,
                      text: &str,
                      replaces: Vec<Id>| {
            let mut data = json!({
                "memory": memory,
                "bot": bot,
                "kind": kind,
                "scope": scope,
                "author": author,
                "author_bot": author_bot,
                "acting": owner,
                "source": Id::new(),
                "source_kind": "command",
                "text": text,
                "replaces": replaces,
            });
            if let Some(scope_id) = scope_id {
                data["scope_id"] = json!(scope_id);
            }
            EventDraft::new(EventKind::MemoryAdded, Author::Bot(bot), data).acting(owner)
        };
        fixture
            .space
            .record(
                Id::new(),
                "owner-memories",
                vec![
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Solo"}),
                    ),
                    memory(m1, "note", "owner", None, bot, true, "first", vec![]),
                    memory(m2, "note", "owner", None, bot, true, "second", vec![m1]),
                    memory(m3, "rule", "owner", None, owner, false, "rule", vec![]),
                    memory(m4, "note", "group", Some(group), bot, true, "group", vec![]),
                ],
                json!({}),
            )
            .await;

        let context = fixture.space.context();
        let shown = bot_show(&context, &fixture.owner, bot).await.unwrap();
        // m1 was superseded and m4 belongs to a Group: two active Owner entries.
        assert_eq!(shown.result["bot"]["owner_memory_count"], json!(2));
        assert_eq!(shown.result["bot"]["uses_personal_model"], json!(true));
        let listed = bot_list(&context, &fixture.owner).await.unwrap();
        let entry = listed
            .result
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == json!(bot))
            .expect("the owner lists the Bot");
        assert_eq!(entry["owner_memory_count"], json!(2));
        assert_eq!(entry["uses_personal_model"], json!(true));

        // Another reader gets neither owner-only field.
        {
            let state = fixture.space.plane.state.read().unwrap();
            let bot_view = state.bots[&bot].clone();
            let counts = HashMap::from([(bot, 2_u32)]);
            let other_view = viewed_bot(
                &state,
                &bot_view,
                fixture.other.id,
                None,
                BotUsage::default(),
                &counts,
            )
            .unwrap();
            assert!(other_view.get("owner_memory_count").is_none());
            assert!(other_view.get("uses_personal_model").is_none());
        }
    }

    #[tokio::test]
    async fn a_personal_model_bot_joins_solo_containers_and_shared_runs_are_refused() {
        use crate::commands::execute;
        use crate::identity::Session;
        use neha::record::GroupMemberRef;
        use neha::surface::{CommandCall, GroupCreate};

        let fixture = personal_fixture().await;
        let context = fixture.space.context();
        let session = Session {
            id: Id::new(),
            kind: "web".to_owned(),
            name: String::new(),
            created_at: 0,
            last_seen: 0,
            credential_source: None,
        };
        let (owner, other, bot) = (fixture.owner.id, fixture.other.id, fixture.bot);

        // A Personal Model Bot joins a solo Group.
        let created = execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
                name: "Solo".to_owned(),
                description: None,
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await
        .expect("a Personal Model Bot joins a solo Group");
        let solo_group: Id = serde_json::from_value(created.result["group"].clone()).unwrap();
        {
            let state = fixture.space.plane.state.read().unwrap();
            let bot_view = state.bots[&bot].clone();
            assert!(
                crate::model::personal::admit(&state, &bot_view, solo_group, owner).is_ok(),
                "a solo Group accepts the Personal Model"
            );
        }

        // A Group created already shared refuses a Personal Model Bot, and an
        // already-shared Group refuses it through both join commands.
        for shared_create in [
            GroupCreate {
                name: "Shared users".to_owned(),
                description: None,
                users: vec![other],
                bots: vec![bot],
                public: false,
            },
            GroupCreate {
                name: "Shared public".to_owned(),
                description: None,
                users: Vec::new(),
                bots: vec![bot],
                public: true,
            },
        ] {
            let error = match execute(
                &context,
                &fixture.owner,
                &session,
                Id::new(),
                CommandCall::GroupCreate(shared_create),
            )
            .await
            {
                Ok(_) => panic!("a Personal Model Bot cannot join a Group created shared"),
                Err(error) => error,
            };
            assert_eq!(error.code(), ErrorCode::InvalidArgument);
            assert!(
                error.message().contains("shared Group"),
                "the refusal names the shared Group: {error}"
            );
        }
        let shared_group_created = execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
                name: "Shared".to_owned(),
                description: None,
                users: vec![other],
                bots: Vec::new(),
                public: false,
            }),
        )
        .await
        .expect("a shared Group without a Personal Model Bot is created");
        let shared_group: Id =
            serde_json::from_value(shared_group_created.result["group"].clone()).unwrap();
        let error = match execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::GroupGrantSet {
                group: shared_group,
                principal: neha::record::GroupPrincipal::Bot { id: bot },
                role: neha::record::GroupRole::Post,
            },
        )
        .await
        {
            Ok(_) => panic!("GroupGrantSet refuses a Personal Model Bot on a shared Group"),
            Err(error) => error,
        };
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        let error = match execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::GroupMemberAdd {
                group: shared_group,
                member: GroupMemberRef::Bot { id: bot },
            },
        )
        .await
        {
            Ok(_) => panic!("GroupMemberAdd refuses a Personal Model Bot on a shared Group"),
            Err(error) => error,
        };
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        // A second human still joins the solo Group; the transition to shared
        // happens and the Run boundary takes over.
        execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::GroupMemberAdd {
                group: solo_group,
                member: GroupMemberRef::User { id: other },
            },
        )
        .await
        .expect("a second human joins a solo Group with a Personal Model Bot");
        // An Everyone Grant on another solo Group with the same Bot is also a
        // solo-to-shared transition and is allowed.
        let public_group_created = execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
                name: "Solo public".to_owned(),
                description: None,
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await
        .expect("a second solo Group accepts the Personal Model Bot");
        let public_group: Id =
            serde_json::from_value(public_group_created.result["group"].clone()).unwrap();
        execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::GroupGrantSet {
                group: public_group,
                principal: neha::record::GroupPrincipal::Everyone,
                role: neha::record::GroupRole::Read,
            },
        )
        .await
        .expect("Everyone makes the solo Group shared without removing its Bot");

        // A solo Board accepts the Bot; sharing the Board is a Board-level
        // decision owned by the Board command, so it is checked in its tests.
        let board_created = execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::BoardCreate {
                name: "Solo Board".to_owned(),
                description: None,
                users: Vec::new(),
                bots: vec![bot],
                claimants: Vec::new(),
                tags: Vec::new(),
                public: false,
            },
        )
        .await
        .expect("a Personal Model Bot joins a solo Board");
        let solo_board: Id = serde_json::from_value(board_created.result["board"].clone()).unwrap();
        {
            let state = fixture.space.plane.state.read().unwrap();
            let bot_view = state.bots[&bot].clone();
            assert!(
                crate::model::personal::admit(&state, &bot_view, solo_board, owner).is_ok(),
                "a solo Board accepts the Personal Model"
            );
        }
        // Adding a second human to the solo Board is allowed; the Board is now
        // shared, so its Runs refuse the Personal Model while the 1:1 Chat
        // keeps working.
        execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::BoardGrantSet {
                board: solo_board,
                principal: neha::record::GroupPrincipal::User { id: other },
                role: neha::record::GroupRole::Post,
            },
        )
        .await
        .expect("a second human joins a solo Board with a Personal Model Bot");

        // Sharing the Bot itself to others stays refused.
        let error = match execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::BotSharing(BotSharing {
                bot,
                access: neha::record::BotAccess::Everyone,
            }),
        )
        .await
        {
            Ok(_) => panic!("a Personal Model Bot cannot be shared directly"),
            Err(error) => error,
        };
        assert_eq!(error.code(), ErrorCode::InvalidArgument);

        // The Bot's own 1:1 Chat keeps working while its Groups and Board are
        // shared; each shared container refuses the Personal Model at the Run
        // boundary, and the solo containers still accept it.
        {
            let state = fixture.space.plane.state.read().unwrap();
            let bot_view = state.bots[&bot].clone();
            let refusal = crate::model::personal::admit(&state, &bot_view, solo_group, owner)
                .expect_err("the now-shared solo Group refuses the Personal Model");
            assert_eq!(refusal, crate::model::personal::Refusal::NotPrivate);
            let refusal = crate::model::personal::admit(&state, &bot_view, shared_group, owner)
                .expect_err("a shared Group refuses the Personal Model");
            assert_eq!(refusal, crate::model::personal::Refusal::NotPrivate);
            let refusal = crate::model::personal::admit(&state, &bot_view, solo_board, owner)
                .expect_err("the now-shared Board refuses the Personal Model");
            assert_eq!(refusal, crate::model::personal::Refusal::NotPrivate);
            assert!(
                crate::model::personal::admit(&state, &bot_view, fixture.chat, owner).is_ok(),
                "the Bot's 1:1 Chat is not affected by shared containers"
            );
            let refusal = crate::model::personal::admit(&state, &bot_view, fixture.chat, other)
                .expect_err("another User cannot run the owner's Personal Model");
            assert_eq!(refusal, crate::model::personal::Refusal::NotOwner);
        }

        let bot_view = fixture.space.plane.state.read().unwrap().bots[&bot].clone();
        let resolved = fixture
            .space
            .deps()
            .model
            .resolve_run_model(
                None,
                &fixture.space.plane.state,
                &bot_view,
                fixture.chat,
                owner,
                None,
            )
            .await
            .expect("the 1:1 Chat still resolves its Personal Model");
        assert_eq!(resolved.model.id, fixture.model);
        let error = fixture
            .space
            .deps()
            .model
            .resolve_run_model(
                None,
                &fixture.space.plane.state,
                &bot_view,
                shared_group,
                owner,
                None,
            )
            .await
            .expect_err("a Run in the shared Group refuses the Personal Model");
        assert!(
            error.message().contains("Personal Model"),
            "the refusal names the Personal Model: {error}"
        );
    }
}
