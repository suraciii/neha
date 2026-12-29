//! Creating a Bot: the checked fields, the plan a create builds before its
//! single append, the first Primary Bot offer, and the rollback work a
//! failed append leaves.

use super::*;
use crate::commands::recorded_actor;
use neha::surface::BotResponseMode;
use neha_space_api::responses::{BotCreateResult, BotCreatedView, ChatIdentity};

/// Returns a recorded Bot create's outcome, but only to the account that
/// created the Bot.
///
/// The receipt's actor is authoritative. A row written before it names its
/// creator as the legacy `user` marker or, older still, as `bot.owner`; both
/// fallbacks can only replay the same create, whose fingerprint already
/// matched, to that owner. Another account is refused either way.
async fn replay_owned_bot_create(
    store: &neha_record_sql::store::ProjectedStore,
    command_id: Id,
    fingerprint: &str,
    account: &Account,
) -> Result<Option<Outcome>, ApiError> {
    let Some(record) = store.command(command_id).await.map_err(store_error)? else {
        return Ok(None);
    };
    let owner = recorded_actor(&record, |result| {
        result
            .get("bot")
            .and_then(|bot| bot.get("owner"))
            .and_then(Value::as_str)
            .and_then(|owner| owner.parse::<Id>().ok())
    })?;
    if owner != Some(account.id) {
        return Err(ApiError::forbidden(
            "a recorded command belongs to another User",
        ));
    }
    if record.fingerprint != fingerprint {
        return Err(ApiError::idempotency_conflict(format!(
            "command {command_id} was reused with different parameters"
        )));
    }

    Ok(Some(existing_outcome(store, command_id, record).await?))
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
pub(in crate::commands) struct BotCreateFields {
    /// Its trimmed, non-empty name.
    pub(in crate::commands) name: String,
    /// Its chosen picture, when the caller named one.
    pub(in crate::commands) picture: Option<BotPicture>,
    /// The lasting instructions it starts with.
    pub(in crate::commands) instructions: Option<String>,
    /// The one-line description it starts with.
    pub(in crate::commands) description: Option<String>,
}

/// Checks the name, picture, instructions, and description of a new Bot.
///
/// Every create path runs these checks before it reads the record, so a
/// refused argument and a retried command answer before anything is written.
pub(in crate::commands) fn check_bot_create_fields(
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
pub(in crate::commands) struct BotCreatePlanInput {
    /// Its checked fields.
    pub(in crate::commands) fields: BotCreateFields,
    /// The Computer the caller named, or the offered default.
    pub(in crate::commands) computer: Option<BotComputer>,
    /// The Model it asks for; absent uses the Space default.
    pub(in crate::commands) model: Option<Id>,
    /// The thinking level it asks for; absent uses the Space default.
    pub(in crate::commands) thinking: Option<ThinkingLevel>,
}

/// The work outside the record one Bot creation leaves behind.
#[derive(Clone)]
pub(in crate::commands) struct BotCreateEffects {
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
    pub(in crate::commands) fn rollback(&self, context: &BotsEnv<'_>) {
        if self.computer_created {
            discard_hosted_workspace(&context.workspace(), self.computer);
        }
        if let Some(workspace) = &self.created_workspace {
            let _ = std::fs::remove_dir_all(workspace);
        }
    }

    /// Notes the Computer assignment once the record holds the creation.
    pub(in crate::commands) async fn note_assigned(&self, context: &BotsEnv<'_>) {
        note_bot_assigned(
            &context.workspace(),
            self.computer,
            self.assigned_hosted,
            self.assigned_non_default_hosted,
        )
        .await;
    }
}

/// A planned Bot creation: identities, record drafts, and rollback work.
pub(in crate::commands) struct BotCreatePlan {
    /// The new Bot.
    pub(in crate::commands) bot: Id,
    /// Its owner 1:1 Chat.
    pub(in crate::commands) chat: Id,
    /// Its assigned Computer.
    pub(in crate::commands) computer: Id,
    /// The Computer as the result shows it.
    pub(in crate::commands) computer_view: ComputerView,
    /// Its trimmed name.
    pub(in crate::commands) name: String,
    /// Its checked instructions.
    pub(in crate::commands) instructions: Option<String>,
    /// Its checked description.
    pub(in crate::commands) description: Option<String>,
    /// The picture it records.
    pub(in crate::commands) picture: BotPicture,
    /// The Model it records, when named.
    pub(in crate::commands) model: Option<Id>,
    /// The thinking level it records, when named.
    pub(in crate::commands) thinking: Option<ThinkingLevel>,
    /// The named Model's display name, when one was named.
    pub(in crate::commands) created_model_name: Option<String>,
    /// Its locked workspace folder.
    pub(in crate::commands) workspace_dir: String,
    /// Whether the owner reads the folder name.
    pub(in crate::commands) visible_workspace_dir: bool,
    /// The creation events in record order: the Computer's creation when one
    /// is made, then the Bot and its Chat.
    pub(in crate::commands) drafts: Vec<EventDraft>,
    /// The cleanup and assignment work outside the record.
    pub(in crate::commands) effects: BotCreateEffects,
}

/// Plans one Bot creation under the caller's `approvals` and
/// `computer_assignments` locks.
///
/// The plan names the Bot, validates its Model and thinking level, picks or
/// creates its Computer, locks its workspace folder, and builds the
/// `BotCreated` and `ChatCreated` drafts without appending them. A caller
/// folds the drafts into its own single append; [`BotCreateEffects::rollback`]
/// discards a Computer or Workspace the plan made when that append fails.
pub(in crate::commands) async fn plan_bot_create(
    context: &BotsEnv<'_>,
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
    let deployment = load_deployment_catalog(
        context.billing.delegated_models(context.core.space_id),
        Some((context.core.identity, account.id)),
    )
    .await;
    let policy = context
        .core
        .store
        .usage()
        .quota_policy()
        .await
        .unwrap_or_default();
    let created_model_name = {
        let state = context
            .core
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
            let view = local_computer(context.core.state, account.id)?.ok_or_else(|| {
                ApiError::invalid_argument(
                    "there is no Local Computer; run `neha computer pair` on this machine",
                )
            })?;
            (
                view.id,
                viewed_computer(
                    &view,
                    context.computers.runtime,
                    context.computers.links,
                    context.computers.ssh,
                    context.computers.worker.map(AsRef::as_ref),
                    context.computers.compute_meter,
                ),
                None,
                None,
            )
        }
        Some(BotComputer::Hosted) => {
            let (view, draft) = fresh_hosted(&context.workspace(), account)?;
            let workspace = local_workspace_rollback(&context.workspace(), true, &view);
            (
                view.id,
                viewed_computer(
                    &view,
                    context.computers.runtime,
                    context.computers.links,
                    context.computers.ssh,
                    context.computers.worker.map(AsRef::as_ref),
                    context.computers.compute_meter,
                ),
                Some(draft),
                workspace,
            )
        }
        Some(BotComputer::Id(computer)) => {
            let view = {
                let state = context
                    .core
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
                    view.working_dir = hosted_workspace(&context.workspace(), computer)?
                        .to_string_lossy()
                        .into_owned();
                }
                view
            };
            (
                computer,
                viewed_computer(
                    &view,
                    context.computers.runtime,
                    context.computers.links,
                    context.computers.ssh,
                    context.computers.worker.map(AsRef::as_ref),
                    context.computers.compute_meter,
                ),
                None,
                None,
            )
        }
        None => {
            let (view, draft) = offer_computer(&context.workspace(), account)?;
            let workspace = local_workspace_rollback(&context.workspace(), draft.is_some(), &view);
            (
                view.id,
                viewed_computer(
                    &view,
                    context.computers.runtime,
                    context.computers.links,
                    context.computers.ssh,
                    context.computers.worker.map(AsRef::as_ref),
                    context.computers.compute_meter,
                ),
                draft,
                workspace,
            )
        }
    };
    let computer_created = created_computer.is_some();
    // The Bot's folder name inside its Computer's Workspace is locked for the
    // Bot's lifetime. It never collides with another Bot's folder or with a
    // reserved device name, ignoring case across Unicode. One primary-key
    // lookup checks the at most three candidate names the derivation can pick.
    let (workspace_dir, visible_workspace_dir) = {
        let candidates = bot_workspace_dir_candidates(&name, bot);
        let existing =
            bot_workspace_existing_dirs(&context.workspace(), computer, candidates).await?;
        let workspace_dir = neha::folder::derive_bot_workspace_dir(&name, bot, existing);
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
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
    context: &BotsEnv<'_>,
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
pub(in crate::commands) async fn bot_create_with_capabilities(
    context: &BotsEnv<'_>,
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
    context: &BotsEnv<'_>,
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
        replay_owned_bot_create(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // A new Bot's inherited default Model and thinking level are checked
    // below. The approvals lock is the one a default Model change and a
    // Provider refresh take, so the answer stays true through the event; the
    // assignment lock then keeps two creates from making the same Space
    // Computer twice. Nothing takes the assignment lock before this one.
    let _decisions = context.core.locks.approvals().await;
    let _assignment = context.core.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_bot_create(context.core.store, command_id, &fingerprint, account).await?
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
    let mut result = serde_json::to_value(BotCreateResult {
        bot: BotCreatedView {
            id: plan.bot,
            owner: account.id,
            access: BotAccess::OwnerOnly,
            manage_bots: false,
            name: plan.name,
            description: plan.description,
            instructions: plan.instructions,
            working_dir: plan.visible_workspace_dir.then_some(plan.workspace_dir),
            computer: plan.computer,
            chat: plan.chat,
            viewer_chat: Some(plan.chat),
            full_access: false,
            grants: Vec::new(),
            read_grants: None,
            thinking: plan.thinking,
            model: plan.model,
            model_name: plan.created_model_name,
            picture: plan.picture,
            response_mode: BotResponseMode::Mentions,
            usage: BotUsage::default(),
        },
        computer: plan.computer_view,
        chat: ChatIdentity {
            id: plan.chat,
            owner: account.id,
            bot: plan.bot,
        },
        user: Some(account.id),
    })
    .map_err(json_error)?;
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
        context.core.store,
        account.id,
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
        return replay_owned_bot_create(context.core.store, command_id, &fingerprint, account)
            .await?
            .ok_or_else(|| ApiError::internal("the recorded Bot create vanished"));
    }
    if installed_any {
        context.plugins.mcp_tools.invalidate();
    }
    effects.note_assigned(context).await;
    // The Space management tool's Bot create carries the Plugins and Skills
    // it assembled beside the typed create answer.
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
    context: &crate::commands::WorkspaceEnv<'_>,
    account: &Account,
) -> Result<Option<Outcome>, ApiError> {
    // Fast path: once a User already has a Primary Bot, return without
    // contending on command write locks so concurrent WebSocket handshakes
    // never block behind in-flight writes.
    {
        let state = context
            .core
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
    let _decisions = context.core.locks.approvals().await;
    let _assignment = context.core.locks.computer_assignments().await;
    let restore = {
        let state = context
            .core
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
    let picture = BotPicture::Vermilion;
    let (computer, created_computer) = offer_computer(context, account)?;
    let assigned_hosted = computer.kind == "hosted";
    let assigned_non_default_hosted = assigned_hosted && !computer.space;
    let computer_created = created_computer.is_some();
    let workspace = local_workspace_rollback(context, created_computer.is_some(), &computer);
    // The first Bot reads the same folder rules as `bot_create`: its folder
    // name is locked beside the Computer it lands on, so a later Bot named
    // `Neha` takes a suffixed folder instead of inheriting these files.
    let (workspace_dir, visible_workspace_dir) = {
        let candidates = bot_workspace_dir_candidates(&name, bot);
        let existing = bot_workspace_existing_dirs(context, computer.id, candidates).await?;
        let workspace_dir = neha::folder::derive_bot_workspace_dir(&name, bot, existing);
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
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
    let computer_view = viewed_computer(
        &computer,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    );
    let answer = PrimaryBotOfferResult {
        bot: PrimaryBotOfferBot {
            id: bot,
            owner: account.id,
            access: BotAccess::OwnerOnly,
            manage_bots: false,
            name,
            working_dir: visible_workspace_dir.then_some(workspace_dir),
            computer: computer.id,
            chat,
            viewer_chat: chat,
            full_access: false,
            grants: Vec::new(),
            thinking: None,
            model: None,
            picture,
            usage: BotUsage::default(),
        },
        computer: computer_view,
        chat: ChatIdentity {
            id: chat,
            owner: account.id,
            bot,
        },
        primary_bot: bot,
        user: account.id,
    };
    let result = serde_json::to_value(&answer).map_err(json_error)?;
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
            context.core.store,
            account.id,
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
                .core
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
    context: &crate::commands::WorkspaceEnv<'_>,
    computer_created: bool,
    computer: &neha_record::state::ComputerView,
) -> Option<std::path::PathBuf> {
    (computer_created && computer.kind == "hosted" && !context.computers.hosted.is_worker())
        .then(|| std::path::PathBuf::from(&computer.working_dir))
}

/// The answer of the deterministic Primary Bot offer.
///
/// The offer is not a client command: the server records it so every handshake
/// observes the same first Bot, and a Provider write that triggers it keeps
/// only its events. The shape therefore stays private to this module.
#[derive(serde::Serialize)]
struct PrimaryBotOfferResult {
    bot: PrimaryBotOfferBot,
    computer: ComputerView,
    chat: ChatIdentity,
    primary_bot: Id,
    user: Id,
}

/// The Bot the Primary Bot offer made.
#[derive(serde::Serialize)]
struct PrimaryBotOfferBot {
    id: Id,
    owner: Id,
    access: BotAccess,
    manage_bots: bool,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    working_dir: Option<String>,
    computer: Id,
    chat: Id,
    viewer_chat: Id,
    full_access: bool,
    grants: Vec<String>,
    thinking: Option<ThinkingLevel>,
    model: Option<Id>,
    picture: BotPicture,
    usage: BotUsage,
}
