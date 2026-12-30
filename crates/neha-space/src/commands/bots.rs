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
    BotsEnv, Outcome, append, append_with_secrets, checked_grant, computer_users,
    discard_hosted_workspace, effective_space_default_model_id, existing_outcome, fresh_hosted,
    hosted_workspace, json_error, load_deployment_catalog, local_computer, normalized_grants_for,
    offer_computer, read_json, recorded_outcome, replay_owned, stop_end_events, store_error,
    viewed_computer, viewed_computer_for,
};
use neha_space_api::responses::{BotListEntry, BotShowResult};

mod create;
mod delete;
mod move_bot;
mod update;
mod view;

// The surface this module offered before its split: `commands`, the template
// import, and the other command families reach these through `bots`.
pub(crate) use self::create::bot_create;
pub(super) use self::create::bot_create_with_capabilities;
pub use self::create::ensure_primary_bot;
#[allow(unused_imports)]
pub(super) use self::create::{BotCreateEffects, BotCreateFields};
pub(super) use self::create::{
    BotCreatePlan, BotCreatePlanInput, check_bot_create_fields, plan_bot_create,
};
pub(crate) use self::delete::{bot_delete, bot_delete_inner};
pub(crate) use self::move_bot::bot_move;
pub(super) use self::update::bot_update_with_capabilities;
pub(crate) use self::update::{bot_grant_landing, bot_sharing, bot_update};
pub(crate) use self::view::{bot_list, bot_show};

// The parts the submodules share with each other.
#[cfg(test)]
use self::delete::{BotDeletePlan, build_bot_delete_drafts};
use self::update::check_instructions;
use self::view::{
    bot_usage_for_caller, bot_workspace_dir_candidates, bot_workspace_existing_dirs, viewed_bot,
    workspace_folder_visible,
};

/// Notes that a Bot was assigned to a Hosted Computer.
///
/// A non-default Hosted Computer clears `unassigned_since` so its archive
/// deadline is the full idle window again. An `archived` Computer is restored
/// when a Bot is assigned to it: the owner clearly intends to use it, and the
/// next Run would need its Workspace anyway.
async fn note_bot_assigned(
    context: &crate::commands::WorkspaceEnv<'_>,
    computer: Id,
    hosted: bool,
    non_default_hosted: bool,
) {
    let now = neha::time::Timestamp::now().as_microseconds();
    if hosted
        && non_default_hosted
        && context
            .core
            .store
            .archives()
            .workspace_archive_policy()
            .is_active()
    {
        if let Err(error) = context
            .core
            .store
            .archives()
            .clear_computer_unassigned(computer, now)
            .await
        {
            tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.assigned_failed",
                computer_id = %computer,
                error_message = neha::diagnostics::scrub_error(&error.to_string()).as_str(),
                "a Bot assignment could not clear the Computer's unassigned time"
            );
        } else if let Some(worker) = context.computers.worker.map(AsRef::as_ref) {
            let mut memory = worker.archive_memory();
            if let Some(row) = memory.rows.get_mut(&computer) {
                row.unassigned_since = None;
                row.updated_at = now;
            }
        }
    }
    if hosted
        && let Some(worker) = context.computers.worker.map(AsRef::as_ref)
        && worker.workspace_archive_state(computer)
            == neha_record_sql::store::archive::WorkspaceArchiveState::Archived
    {
        worker.clear_workspace_restore_backoff(computer);
        if worker.wake(computer).await.is_ok() {
            context.computers.links.notify_change(computer);
        }
    }
}

/// Notes that the last Bot was removed from a non-default Hosted Computer.
async fn note_bot_unassigned(context: &BotsEnv<'_>, computer: Id) {
    if !context
        .core
        .store
        .archives()
        .workspace_archive_policy()
        .is_active()
    {
        return;
    }
    let now = neha::time::Timestamp::now().as_microseconds();
    if let Err(error) = context
        .core
        .store
        .archives()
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
    if let Some(worker) = context.computers.worker.map(AsRef::as_ref) {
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
                        multipart_upload_id: None,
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
        if model.is_voice_only() || !model.tools {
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
        if model.is_voice_only() || !model.tools {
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

#[cfg(test)]
mod tests;
