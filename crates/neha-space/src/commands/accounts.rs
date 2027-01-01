//! Space Users, roles, ownership, and settings on the Command surface.

use neha::config::{
    DEFAULT_AUTOMATIONS_CONCURRENT, DEFAULT_MAX_CONCURRENT_RUNS_PER_BOT,
    DEFAULT_MAX_CONCURRENT_SUBAGENTS, MAX_CONCURRENT_RUNS_PER_BOT_RANGE,
    MAX_CONCURRENT_SUBAGENTS_RANGE, SpaceLimitsOverride,
};
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunOrigin, RunStatus, SpaceLimitsUpdated};
use neha::surface::SpaceLimitPatch;
use serde_json::json;

use super::authority::{members, owns_space, require_still_administers};
use crate::error::{ApiError, identity_error};
use crate::identity::Account;
use neha_record::state::{RunView, State, UserView};
use neha_space_api::responses::{
    SpaceConcurrencyUsage, SpaceLimitEntry, SpaceLimitSource, SpaceLimitsUpdateResult,
    SpaceLimitsView, SpaceQuotasUpdateResult, SpaceSettings, SpaceUpdateResult, UserRoleResult,
};

use super::{
    AccountsEnv, Outcome, append, json_error, read, recorded_outcome, replay_owned, store_error,
};

/// Returns the User list as it will read once `user` takes `role`.
fn members_after_role(state: &State, user: Id, role: neha::role::Role) -> Vec<UserView> {
    let users: Vec<UserView> = members(state)
        .cloned()
        .map(|mut view| {
            if view.id == user {
                view.role = role;
            }
            view
        })
        .collect();

    users
}

/// Returns the User list as it will read once the Space transfers.
fn members_after_transfer(state: &State, from: Id, to: Id) -> Vec<UserView> {
    let users: Vec<UserView> = members(state)
        .cloned()
        .map(|mut view| {
            if view.id == from {
                view.role = neha::role::Role::Admin;
            } else if view.id == to {
                view.role = neha::role::Role::Owner;
            }
            view
        })
        .collect();

    users
}

/// Synchronously reconciles the directory after a role Event commits. The
/// caller retries the same command after a failure; its recorded Event is not
/// written twice.
async fn sync_record_directory(context: &AccountsEnv<'_>) -> Result<(), ApiError> {
    context
        .deployment
        .directory
        .sync_record_directory(context.core.space_id)
        .await
        .map_err(ApiError::from)
}

/// Changes a User's role; only the Space Owner may.
pub(super) async fn user_set_role(
    context: &AccountsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    user: Id,
    role: neha::role::Role,
) -> Result<Outcome, ApiError> {
    let _roles = context.core.locks.roles().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        sync_record_directory(context).await?;
        return Ok(outcome);
    }
    if !owns_space(context.core.state, account.id)? {
        return Err(ApiError::forbidden("only the Space Owner changes a role"));
    }
    if role.owns() {
        return Err(ApiError::invalid_argument(
            "ownership moves only by transfer",
        ));
    }
    let target = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let target = state
            .users
            .get(&user)
            .ok_or_else(|| ApiError::not_found("no such User"))?;
        if target.role.owns() {
            return Err(ApiError::invalid_argument(
                "the Space Owner's role changes only by transfer",
            ));
        }
        target.id
    };
    if !context
        .deployment
        .member_active(context.core, target)
        .await?
    {
        return Err(ApiError::not_found("no such User"));
    }
    if target == account.id {
        return Err(ApiError::invalid_argument(
            "the Space Owner cannot change its own role",
        ));
    }
    let draft = EventDraft::new(
        EventKind::UserUpdated,
        Author::User(account.id),
        json!({"user": target, "role": role}),
    );
    let result = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let result = UserRoleResult {
            user: account.id,
            users: members_after_role(&state, target, role),
        };
        serde_json::to_value(result).map_err(json_error)?
    };
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        sync_record_directory(context).await?;
        return recorded_outcome(context.core.store, command_id).await;
    }
    context
        .core
        .identity
        .set_role(target, role)
        .await
        .map_err(identity_error)?;
    sync_record_directory(context).await?;

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Transfers the Space to another User; only the Space Owner may.
pub(super) async fn user_transfer(
    context: &AccountsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    user: Id,
) -> Result<Outcome, ApiError> {
    let _roles = context.core.locks.roles().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        sync_record_directory(context).await?;
        return Ok(outcome);
    }
    if !owns_space(context.core.state, account.id)? {
        return Err(ApiError::forbidden(
            "only the Space Owner transfers the Space",
        ));
    }
    if user == account.id {
        return Err(ApiError::invalid_argument(
            "the Space already belongs to this User",
        ));
    }
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.users.contains_key(&user) {
            return Err(ApiError::not_found("no such User"));
        }
    }
    // Serialize against concurrent Cluster / offline Membership departures so
    // a Member cannot have `left_at` committed between `delegated_member_active`
    // and `UserTransferred`, or be departed after becoming the only Owner.
    // Lock order is strictly `context.roles` -> `transfer_lock` -> `directory_lock`.
    let transfer_lock = context
        .deployment
        .directory
        .lock_space_transfer(context.core.space_id)
        .await
        .map_err(ApiError::from)?;
    // A Host removal may have committed `left_at` before this Space finished
    // disposing the Membership. Never transfer to an Account that can no
    // longer sign in here.
    if !context.deployment.member_active(context.core, user).await? {
        return Err(ApiError::not_found("no such User"));
    }
    let draft = EventDraft::new(
        EventKind::UserTransferred,
        Author::User(account.id),
        json!({"to": user}),
    );
    let result = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let result = UserRoleResult {
            user: account.id,
            users: members_after_transfer(&state, account.id, user),
        };
        serde_json::to_value(result).map_err(json_error)?
    };
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        context
            .deployment
            .directory
            .sync_record_directory_locked(context.core.space_id, transfer_lock)
            .await
            .map_err(ApiError::from)?;
        return recorded_outcome(context.core.store, command_id).await;
    }
    context
        .core
        .identity
        .set_role(account.id, neha::role::Role::Admin)
        .await
        .map_err(identity_error)?;
    context
        .core
        .identity
        .set_role(user, neha::role::Role::Owner)
        .await
        .map_err(identity_error)?;
    context
        .deployment
        .directory
        .sync_record_directory_locked(context.core.space_id, transfer_lock)
        .await
        .map_err(ApiError::from)?;

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Changes the Space's settings; only the Space Owner or an Admin may.
///
/// Each setting is a patch: `None` keeps the value the Space holds now, so
/// concurrent updates to different settings do not overwrite each other. The
/// retired `welcome_bot` input is ignored and every write records `true`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn space_update(
    context: &AccountsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    _welcome_bot: Option<bool>,
    automations_paused: Option<bool>,
    allow_personal_providers: Option<bool>,
) -> Result<Outcome, ApiError> {
    // Role changes take this lock too, so an Admin's demotion cannot land
    // between the check and the append: the projection must accept what the
    // command writes.
    let _roles = context.core.locks.roles().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // The account's role was read before this lock; the role that admits the
    // command must be the role that writes it, so a demotion that landed
    // while the lock was taken refuses here rather than records an event the
    // projection would reject on the next start.
    require_still_administers(
        context.core.state,
        account,
        "only the Space Owner or an Admin changes the Space's settings",
    )?;
    // The role lock covers both the state read and the append, so two Admins
    // patching different settings cannot each read the old value and lose one
    // change.
    let (automations_paused, allow_personal) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            automations_paused.unwrap_or(state.automations_paused),
            allow_personal_providers.unwrap_or(state.allow_personal_providers()),
        )
    };
    let mut payload = json!({
        "welcome_bot": true,
        "automations_paused": automations_paused,
    });
    if allow_personal_providers.is_some() {
        payload["allow_personal_providers"] = json!(allow_personal);
    }
    let draft = EventDraft::new(EventKind::SpaceUpdated, Author::User(account.id), payload);
    let result = serde_json::to_value(SpaceUpdateResult {
        welcome_bot: true,
        automations_paused,
        allow_personal_providers: allow_personal,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = context
        .core
        .store
        .append(
            neha_record_sql::store::AppendRequest::new(command_id, fingerprint, vec![draft])
                .with_actor(account.id)
                .with_result(result.clone())
                .with_at(context.core.expiry.clock().now()),
        )
        .await
        .map_err(super::store_error)?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Changes the Space's Hosted Computer quotas; only the Space Owner or an Admin may.
pub(super) async fn space_quotas_update(
    context: &AccountsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    hosted_computers_per_user: u32,
    hosted_computers_per_space: u32,
) -> Result<Outcome, ApiError> {
    // Role changes take this lock too, so an Admin's demotion cannot land
    // between the check and the append.
    let _roles = context.core.locks.roles().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    require_still_administers(
        context.core.state,
        account,
        "only the Space Owner or an Admin changes the Space's settings",
    )?;
    if hosted_computers_per_user == 0 || hosted_computers_per_space == 0 {
        return Err(ApiError::invalid_argument(
            "Hosted Computer quotas must be at least 1",
        ));
    }
    let (max_hosted_computers_per_user, max_hosted_computers_per_space) = context
        .computers
        .worker
        .map(AsRef::as_ref)
        .map_or((None, None), |worker| worker.limit_ceilings());
    if let Some(max) = max_hosted_computers_per_user
        && hosted_computers_per_user > max
    {
        return Err(ApiError::invalid_argument(format!(
            "the per-User Hosted Computer quota cannot exceed the platform limit of {max}"
        )));
    }
    if let Some(max) = max_hosted_computers_per_space
        && hosted_computers_per_space > max
    {
        return Err(ApiError::invalid_argument(format!(
            "the per-Space Hosted Computer quota cannot exceed the platform limit of {max}"
        )));
    }
    if hosted_computers_per_user > hosted_computers_per_space {
        return Err(ApiError::invalid_argument(
            "the per-User Hosted Computer quota cannot exceed the per-Space quota",
        ));
    }
    let draft = EventDraft::new(
        EventKind::SpaceQuotasUpdated,
        Author::User(account.id),
        json!({
            "hosted_computers_per_user": hosted_computers_per_user,
            "hosted_computers_per_space": hosted_computers_per_space,
        }),
    );
    let result = serde_json::to_value(SpaceQuotasUpdateResult {
        hosted_computers_per_user,
        hosted_computers_per_space,
        max_hosted_computers_per_user,
        max_hosted_computers_per_space,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Resolves the three concurrency limits and their provenance.
fn limits_view(
    limits: &neha::config::LimitsConfig,
    ceilings: &neha::config::SpaceLimitCeilings,
    stored: Option<&SpaceLimitsOverride>,
    usage: Option<SpaceConcurrencyUsage>,
) -> SpaceLimitsView {
    let resolved = limits.resolve_concurrency(stored, ceilings);
    let ceilings = ceilings.effective();
    let entry =
        |baseline: u32, default: u32, stored_value: Option<u32>, ceiling: u32, effective: u32| {
            let source = if stored_value.is_some() {
                SpaceLimitSource::Space
            } else if baseline != default {
                SpaceLimitSource::Config
            } else {
                SpaceLimitSource::Default
            };
            let raw = stored_value.unwrap_or(baseline);
            SpaceLimitEntry {
                value: effective,
                default,
                ceiling,
                source,
                clamped: effective < raw,
            }
        };
    SpaceLimitsView {
        max_concurrent_runs_per_bot: entry(
            limits.max_concurrent_runs_per_bot,
            DEFAULT_MAX_CONCURRENT_RUNS_PER_BOT,
            stored.and_then(|limits| limits.max_concurrent_runs_per_bot),
            ceilings.max_concurrent_runs_per_bot,
            resolved.max_concurrent_runs_per_bot,
        ),
        max_concurrent_subagents: entry(
            limits.max_concurrent_subagents,
            DEFAULT_MAX_CONCURRENT_SUBAGENTS,
            stored.and_then(|limits| limits.max_concurrent_subagents),
            ceilings.max_concurrent_subagents,
            resolved.max_concurrent_subagents,
        ),
        automations_concurrent: entry(
            limits.automations_concurrent,
            DEFAULT_AUTOMATIONS_CONCURRENT,
            stored.and_then(|limits| limits.automations_concurrent),
            ceilings.automations_concurrent,
            resolved.automations_concurrent,
        ),
        usage,
    }
}

/// Whether one Run occupies a concurrency slot now. With no live Run pump
/// (fixtures and shutdown), its recorded Running status is the only signal; a
/// live pump parks Runs it has not started yet while their status still reads
/// Running.
fn run_is_executing(run: &RunView, pumped: bool, runs: &neha_bot::run::RunQueue) -> bool {
    if run.status != RunStatus::Running {
        return false;
    }
    !pumped || runs.has_active_run(run.id)
}

/// Counts Space-wide concurrency occupancy for an administrator's view.
fn concurrency_usage(
    state: &State,
    pumped: bool,
    runs: &neha_bot::run::RunQueue,
) -> SpaceConcurrencyUsage {
    let count = |predicate: &dyn Fn(&neha_record::state::RunView) -> bool| -> u32 {
        u32::try_from(state.runs.values().filter(|run| predicate(run)).count()).unwrap_or(u32::MAX)
    };
    SpaceConcurrencyUsage {
        running_main: count(&|run| run.subagent.is_none() && run_is_executing(run, pumped, runs)),
        queued_main: count(&|run| {
            run.subagent.is_none()
                && (run.status == RunStatus::Queued
                    || (run.status == RunStatus::Running && !run_is_executing(run, pumped, runs)))
        }),
        running_subagents: count(&|run| {
            run.subagent.is_some() && run_is_executing(run, pumped, runs)
        }),
        queued_subagents: count(&|run| {
            run.subagent.is_some()
                && (run.status == RunStatus::Queued
                    || (run.status == RunStatus::Running && !run_is_executing(run, pumped, runs)))
        }),
        active_automations: count(&|run| {
            run.origin == RunOrigin::Automation && run.status.is_active()
        }),
    }
}

/// Returns whether current active work exceeds any of the resolved limits.
fn active_above_limit(
    state: &State,
    resolved: neha::config::ResolvedConcurrencyLimits,
    pumped: bool,
    runs: &neha_bot::run::RunQueue,
) -> bool {
    let mut running_main = std::collections::HashMap::<Id, usize>::new();
    let mut active_subagents = std::collections::HashMap::<Id, usize>::new();
    let mut active_automations = 0usize;
    for run in state.runs.values() {
        if run.subagent.is_none() && run_is_executing(run, pumped, runs) {
            *running_main.entry(run.bot).or_default() += 1;
        }
        if run.subagent.is_some()
            && run.status.is_active()
            && run.status != RunStatus::Queued
            && (run.status != RunStatus::Running || run_is_executing(run, pumped, runs))
        {
            *active_subagents.entry(run.bot).or_default() += 1;
        }
        if run.origin == RunOrigin::Automation && run.status.is_active() {
            active_automations += 1;
        }
    }
    running_main
        .values()
        .any(|&count| count > resolved.max_concurrent_runs_per_bot as usize)
        || active_subagents
            .values()
            .any(|&count| count > resolved.max_concurrent_subagents as usize)
        || active_automations > resolved.automations_concurrent as usize
}

fn validate_limit_patch(
    name: &str,
    patch: SpaceLimitPatch,
    range: std::ops::RangeInclusive<u32>,
    ceiling: u32,
) -> Result<(), ApiError> {
    if let Some(value) = patch.value() {
        if !range.contains(&value) {
            return Err(ApiError::invalid_argument(format!(
                "{name} must be from {} through {}",
                range.start(),
                range.end()
            )));
        }
        if value > ceiling {
            return Err(ApiError::invalid_argument(format!(
                "{name} cannot exceed the platform limit of {ceiling}"
            )));
        }
    }
    Ok(())
}

/// Changes the Space's concurrency limits; only the Space Owner or an Admin may.
pub(super) async fn space_limits_update(
    context: &AccountsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    max_concurrent_runs_per_bot: SpaceLimitPatch,
    max_concurrent_subagents: SpaceLimitPatch,
    automations_concurrent: SpaceLimitPatch,
) -> Result<Outcome, ApiError> {
    let _roles = context.core.locks.roles().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    require_still_administers(
        context.core.state,
        account,
        "only the Space Owner or an Admin changes the Space's settings",
    )?;
    if !context
        .core
        .store
        .space_limits_writable()
        .await
        .map_err(store_error)?
    {
        return Err(ApiError::unavailable(
            "this Space is mid-upgrade; finish migrate-schema --contract before changing concurrency limits",
        ));
    }
    if max_concurrent_runs_per_bot.is_keep()
        && max_concurrent_subagents.is_keep()
        && automations_concurrent.is_keep()
    {
        return Err(ApiError::invalid_argument(
            "at least one concurrency limit must be provided",
        ));
    }
    let ceilings = context.core.config.ceilings.effective();
    validate_limit_patch(
        "max_concurrent_runs_per_bot",
        max_concurrent_runs_per_bot,
        MAX_CONCURRENT_RUNS_PER_BOT_RANGE,
        ceilings.max_concurrent_runs_per_bot,
    )?;
    validate_limit_patch(
        "max_concurrent_subagents",
        max_concurrent_subagents,
        MAX_CONCURRENT_SUBAGENTS_RANGE,
        ceilings.max_concurrent_subagents,
    )?;
    validate_limit_patch(
        "automations_concurrent",
        automations_concurrent,
        neha::config::AUTOMATIONS_CONCURRENT_RANGE,
        ceilings.automations_concurrent,
    )?;
    let pumped = context.run_wake.is_some();
    let runs = context.core.runs;
    let (new_override, old_view, result) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let old_override = state.space_limits.unwrap_or_default();
        let old_view = limits_view(
            &context.core.config.limits,
            &context.core.config.ceilings,
            Some(&old_override),
            None,
        );
        let new_override = SpaceLimitsOverride {
            max_concurrent_runs_per_bot: max_concurrent_runs_per_bot
                .apply(old_override.max_concurrent_runs_per_bot),
            max_concurrent_subagents: max_concurrent_subagents
                .apply(old_override.max_concurrent_subagents),
            automations_concurrent: automations_concurrent
                .apply(old_override.automations_concurrent),
        };
        let stored = (!new_override.is_empty()).then_some(new_override);
        let limits = limits_view(
            &context.core.config.limits,
            &context.core.config.ceilings,
            stored.as_ref(),
            Some(concurrency_usage(&state, pumped, runs)),
        );
        let resolved = context
            .core
            .config
            .limits
            .resolve_concurrency(stored.as_ref(), &context.core.config.ceilings);
        let active_above = active_above_limit(&state, resolved, pumped, runs);
        (
            new_override,
            old_view,
            SpaceLimitsUpdateResult {
                limits,
                active_above_limit: active_above,
            },
        )
    };
    let payload = serde_json::to_value(SpaceLimitsUpdated {
        max_concurrent_runs_per_bot: new_override.max_concurrent_runs_per_bot,
        max_concurrent_subagents: new_override.max_concurrent_subagents,
        automations_concurrent: new_override.automations_concurrent,
    })
    .map_err(json_error)?;
    let draft = EventDraft::new(
        EventKind::SpaceLimitsUpdated,
        Author::User(account.id),
        payload,
    );
    let result_value = serde_json::to_value(&result).map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result_value.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    let new_runs = result.limits.max_concurrent_runs_per_bot.value;
    let old_runs = old_view.max_concurrent_runs_per_bot.value;
    let new_subagents = result.limits.max_concurrent_subagents.value;
    let old_subagents = old_view.max_concurrent_subagents.value;
    // Collect the affected Bots while state is still consistent, then release
    // the roles lock before any wake or scheduler call (lock order
    // groups -> admit -> gate).
    let (main_bots, subagent_bots) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut main_bots = Vec::new();
        let mut subagent_bots = Vec::new();
        for run in state.runs.values() {
            if run.subagent.is_none() {
                let queued = run.status == RunStatus::Queued;
                let parked_running =
                    run.status == RunStatus::Running && !context.core.runs.has_active_run(run.id);
                if queued || parked_running {
                    main_bots.push(run.bot);
                }
            } else if run.status == RunStatus::Queued {
                subagent_bots.push(run.bot);
            }
        }
        main_bots.sort_unstable();
        main_bots.dedup();
        subagent_bots.sort_unstable();
        subagent_bots.dedup();
        (main_bots, subagent_bots)
    };
    let mut queued = Vec::new();
    drop(_roles);
    let run_wake = context.run_wake;
    if let Some(deps) = run_wake {
        if new_runs > old_runs {
            for bot in &main_bots {
                context.core.runs.wake_queued_mains(deps, *bot, None);
            }
        }
        if new_subagents > old_subagents {
            for bot in &subagent_bots {
                context.core.runs.wake_queued_subagents(deps, *bot, None);
            }
        }
    }
    if new_runs > old_runs {
        match crate::commands::schedule_ready_containers(
            context.core.store,
            context.core.state,
            context.core.locks.groups(),
            context.core.runs,
            context.core.effective_max_concurrent_runs_per_bot(),
        )
        .await
        {
            Ok(scheduled) => {
                if let Some(deps) = run_wake {
                    for bot in &scheduled {
                        context.core.runs.wake_queued_mains(deps, *bot, None);
                    }
                } else {
                    queued.extend(scheduled);
                }
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::command",
                    event = "space.limits.schedule.fail",
                    error = ?error,
                    "the Board scheduler could not pick up ready Tasks after a concurrency limit increase"
                );
            }
        }
    }
    if run_wake.is_none() && new_runs > old_runs {
        queued.extend(main_bots.iter().copied());
    }
    queued.sort_unstable();
    queued.dedup();
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: result_value,
        queued,
        events: appended.events,
    })
}

/// Reads the Space settings a client may see.
pub(super) async fn space_settings(
    context: &AccountsEnv<'_>,
    acting: Option<Id>,
) -> Result<Outcome, ApiError> {
    // A subdomain Space needs the root it signs in at. A SingleOrigin Space
    // is its own root, so the client's own origin is the answer and no
    // listener address is sent to a remote client.
    let your_spaces_url = if matches!(
        context.core.config.policy.address_mode,
        crate::config::AddressMode::Subdomain { .. }
    ) {
        context
            .deployment
            .authority
            .root_origin(context.core.space_id)
            .await
            .map_err(|message| {
                ApiError::internal(format!("Control Plane authentication failed: {message}"))
            })?
    } else {
        None
    };
    // The name only labels the page, so a directory read failure falls back to
    // `null` instead of failing the settings the form needs.
    let space_name = context
        .deployment
        .authority
        .space_name(context.core.space_id)
        .await
        .ok()
        .flatten();

    let actor = acting.map(|user_id| (context.core.identity, user_id));
    let deployment = crate::model::deployment::load_deployment_catalog(
        context.billing.delegated_models(context.core.space_id),
        actor,
    )
    .await;
    let policy = context
        .core
        .store
        .usage()
        .quota_policy()
        .await
        .unwrap_or_default();

    let pumped = context.run_wake.is_some();
    let runs = context.core.runs;
    read(context.core.state, |state| {
        let effective_default_id = crate::model::deployment::effective_space_default_model_id(
            state,
            &policy,
            deployment.as_ref(),
        );
        let default_model = effective_default_id.and_then(|id| {
            state.models.get(&id).or_else(|| {
                deployment
                    .as_ref()
                    .and_then(|catalog| catalog.models.iter().find(|model| model.id == id))
            })
        });
        let default_thinking = default_model
            .filter(|model| model.thinks)
            .and_then(|model| {
                neha_bot::run::selected_default_thinking(model, state.default_thinking)
            });
        serde_json::to_value(SpaceSettings {
            welcome_bot: state.welcome_bot(),
            automations_paused: state.automations_paused,
            allow_personal_providers: state.allow_personal_providers(),
            default_thinking,
            default_thinking_preference: state.default_thinking,
            hosted: context.core.deployment != crate::config::DeploymentMode::Local,
            your_spaces_url,
            space_name,
            space_id: None,
            solo_local: Some(super::authority::is_solo_local(
                context.core.deployment,
                state,
            )),
            limits: Some(limits_view(
                &context.core.config.limits,
                &context.core.config.ceilings,
                state.space_limits.as_ref(),
                acting.and_then(|user_id| {
                    state
                        .users
                        .get(&user_id)
                        .is_some_and(|user| user.role.administers())
                        .then(|| concurrency_usage(state, pumped, runs))
                }),
            )),
        })
        .map_err(json_error)
    })
}

/// Lists the Space's Users and their recorded roles.
///
/// Account-security metadata belongs to the Control Plane's `/api/space/members`.
pub(super) async fn user_list(context: &AccountsEnv<'_>) -> Result<Outcome, ApiError> {
    read(context.core.state, |state| {
        let users: Vec<UserView> = members(state).cloned().collect();
        serde_json::to_value(users).map_err(json_error)
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use neha::error::ErrorCode;
    use serde_json::json;

    use super::*;
    use crate::commands::fixtures::TestSpace;
    use crate::workers::{WorkerConfig, WorkerRuntime};

    fn worker(max_user: Option<u32>, max_space: Option<u32>) -> Arc<WorkerRuntime> {
        let defaults = (
            max_user.map_or(3, |max| max.min(3)),
            max_space.map_or(10, |max| max.min(10)),
        );
        WorkerRuntime::new(
            WorkerConfig::for_test(
                "http://127.0.0.1:9",
                "supervisor-secret",
                false,
                Duration::from_secs(60),
            )
            .with_desktop_limits(defaults.0, defaults.1)
            .with_desktop_limit_ceilings(max_user, max_space),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn desktop_quota_updates_enforce_platform_ceilings_without_breaking_replay() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        space
            .record(
                Id::new(),
                "owner",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
                json!({}),
            )
            .await;
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let runtime = worker(Some(2), Some(3));
        let context = space.context_with_worker(&runtime);
        let command_id = Id::new();

        let saved = space_quotas_update(
            &context.accounts_env(),
            &account,
            command_id,
            "desktop-quotas".to_owned(),
            2,
            3,
        )
        .await
        .unwrap();
        assert_eq!(saved.result["hosted_computers_per_user"], 2);
        assert_eq!(saved.result["hosted_computers_per_space"], 3);
        assert_eq!(saved.result["max_hosted_computers_per_user"], 2);
        assert_eq!(saved.result["max_hosted_computers_per_space"], 3);

        for (per_user, per_space, limit) in [(3, 2, 2), (2, 4, 3)] {
            let error = space_quotas_update(
                &context.accounts_env(),
                &account,
                Id::new(),
                "desktop-quotas".to_owned(),
                per_user,
                per_space,
            )
            .await
            .err()
            .expect("an above-ceiling quota is refused");
            assert_eq!(error.code(), ErrorCode::InvalidArgument);
            assert!(error.message().contains(&limit.to_string()), "{error}");
        }

        // A retry returns the recorded answer even after the deployment lowers
        // its ceiling below the values that this command originally saved.
        let stricter = worker(Some(1), Some(1));
        let replay_context = space.context_with_worker(&stricter);
        let replayed = space_quotas_update(
            &replay_context.accounts_env(),
            &account,
            command_id,
            "desktop-quotas".to_owned(),
            2,
            3,
        )
        .await
        .unwrap();
        assert_eq!(replayed.result, saved.result);
    }
    fn api_err(result: Result<Outcome, ApiError>) -> ApiError {
        match result {
            Ok(_) => panic!("expected the command to refuse"),
            Err(error) => error,
        }
    }

    async fn settings_view(space: &TestSpace, acting: Option<Id>) -> SpaceSettings {
        let context = space.context();
        let value = space_settings(&context.accounts_env(), acting)
            .await
            .unwrap();
        serde_json::from_value::<SpaceSettings>(value.result).unwrap()
    }

    async fn seed_space_limits_users(space: &TestSpace) -> (Id, Id, Id) {
        let owner = Id::new();
        let admin = Id::new();
        let member = Id::new();
        space
            .record(
                Id::new(),
                "space-limits-owner",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
                json!({}),
            )
            .await;
        space
            .record(
                Id::new(),
                "space-limits-admin",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(admin),
                        json!({"display_name": "Grace", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::UserUpdated,
                        Author::User(owner),
                        json!({"user": admin, "role": "admin"}),
                    ),
                ],
                json!({}),
            )
            .await;
        space
            .record(
                Id::new(),
                "space-limits-member",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Eve", "is_admin": false}),
                )],
                json!({}),
            )
            .await;
        (owner, admin, member)
    }

    #[tokio::test]
    async fn space_limits_update_patches_validates_replays_and_records_actor() {
        use neha::config::SpaceLimitCeilings;
        use neha::surface::SpaceLimitPatch;
        use neha_space_api::responses::{SpaceLimitSource, SpaceLimitsUpdateResult};

        let space = TestSpace::builder()
            .ceilings(SpaceLimitCeilings {
                max_concurrent_runs_per_bot: Some(5),
                max_concurrent_subagents: Some(6),
                automations_concurrent: Some(8),
            })
            .open()
            .await;
        let (owner, admin, member) = seed_space_limits_users(&space).await;
        let owner_account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let admin_account = Account {
            id: admin,
            display_name: "Grace".to_owned(),
            is_admin: true,
            role: neha::role::Role::Admin,
        };
        let member_account = Account {
            id: member,
            display_name: "Eve".to_owned(),
            is_admin: false,
            role: neha::role::Role::Member,
        };
        let context = space.context();

        let saved = space_limits_update(
            &context.accounts_env(),
            &owner_account,
            Id::new(),
            "limits-runs".to_owned(),
            SpaceLimitPatch::Set(4),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Keep,
        )
        .await
        .unwrap();
        let saved_result: SpaceLimitsUpdateResult =
            serde_json::from_value(saved.result.clone()).unwrap();
        assert_eq!(saved_result.limits.max_concurrent_runs_per_bot.value, 4);
        assert_eq!(
            saved_result.limits.max_concurrent_runs_per_bot.source,
            SpaceLimitSource::Space
        );
        assert_eq!(saved_result.limits.max_concurrent_runs_per_bot.ceiling, 5);
        assert_eq!(saved_result.limits.max_concurrent_subagents.value, 4);
        assert_eq!(
            saved_result.limits.max_concurrent_subagents.source,
            SpaceLimitSource::Default
        );
        assert!(!saved_result.active_above_limit);

        // A different field updates independently: the runs override stays.
        space_limits_update(
            &context.accounts_env(),
            &admin_account,
            Id::new(),
            "limits-subagents".to_owned(),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Set(6),
            SpaceLimitPatch::Keep,
        )
        .await
        .unwrap();
        {
            let state = space.state.read().unwrap();
            assert_eq!(
                state.space_limits,
                Some(neha::config::SpaceLimitsOverride {
                    max_concurrent_runs_per_bot: Some(4),
                    max_concurrent_subagents: Some(6),
                    automations_concurrent: None,
                })
            );
        }

        // Member is refused; a concurrent demotion also refuses the old Admin.
        let error = api_err(
            space_limits_update(
                &context.accounts_env(),
                &member_account,
                Id::new(),
                "limits-member".to_owned(),
                SpaceLimitPatch::Set(2),
                SpaceLimitPatch::Keep,
                SpaceLimitPatch::Keep,
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::Forbidden);
        space
            .record(
                Id::new(),
                "demote-admin",
                vec![EventDraft::new(
                    EventKind::UserUpdated,
                    Author::User(owner),
                    json!({"user": admin, "role": "member"}),
                )],
                json!({}),
            )
            .await;
        let error = api_err(
            space_limits_update(
                &context.accounts_env(),
                &admin_account,
                Id::new(),
                "limits-demoted".to_owned(),
                SpaceLimitPatch::Set(2),
                SpaceLimitPatch::Keep,
                SpaceLimitPatch::Keep,
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::Forbidden);

        // Hard ranges and Operator ceilings both refuse, naming the limit.
        for (patch, needle) in [
            (SpaceLimitPatch::Set(0), "1 through 64"),
            (SpaceLimitPatch::Set(65), "1 through 64"),
            (SpaceLimitPatch::Set(6), "platform limit of 5"),
        ] {
            let error = api_err(
                space_limits_update(
                    &context.accounts_env(),
                    &owner_account,
                    Id::new(),
                    "limits-ceiling".to_owned(),
                    patch,
                    SpaceLimitPatch::Keep,
                    SpaceLimitPatch::Keep,
                )
                .await,
            );
            assert_eq!(error.code(), ErrorCode::InvalidArgument);
            assert!(error.message().contains(needle), "{error:?}");
        }
        let error = api_err(
            space_limits_update(
                &context.accounts_env(),
                &owner_account,
                Id::new(),
                "limits-automations".to_owned(),
                SpaceLimitPatch::Keep,
                SpaceLimitPatch::Keep,
                SpaceLimitPatch::Set(101),
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        let error = api_err(
            space_limits_update(
                &context.accounts_env(),
                &owner_account,
                Id::new(),
                "limits-empty".to_owned(),
                SpaceLimitPatch::Keep,
                SpaceLimitPatch::Keep,
                SpaceLimitPatch::Keep,
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument);

        // Reset clears one field; resetting every field clears all overrides.
        let reset = space_limits_update(
            &context.accounts_env(),
            &owner_account,
            Id::new(),
            "limits-reset-runs".to_owned(),
            SpaceLimitPatch::Reset,
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Keep,
        )
        .await
        .unwrap();
        let reset_result: SpaceLimitsUpdateResult = serde_json::from_value(reset.result).unwrap();
        assert_eq!(reset_result.limits.max_concurrent_runs_per_bot.value, 3);
        assert_eq!(
            reset_result.limits.max_concurrent_runs_per_bot.source,
            SpaceLimitSource::Default
        );
        assert_eq!(reset_result.limits.max_concurrent_subagents.value, 6);
        space_limits_update(
            &context.accounts_env(),
            &owner_account,
            Id::new(),
            "limits-reset-all".to_owned(),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Reset,
            SpaceLimitPatch::Keep,
        )
        .await
        .unwrap();
        assert_eq!(space.state.read().unwrap().space_limits, None);

        // Replay returns the recorded result without a second event, and the
        // schema 78 actor column records the caller.
        let command_id = Id::new();
        let first = space_limits_update(
            &context.accounts_env(),
            &owner_account,
            command_id,
            "limits-replay".to_owned(),
            SpaceLimitPatch::Set(3),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Keep,
        )
        .await
        .unwrap();
        let events_before = space
            .record
            .events_from(neha::seq::Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events
            .len();
        let replayed = space_limits_update(
            &context.accounts_env(),
            &owner_account,
            command_id,
            "limits-replay".to_owned(),
            SpaceLimitPatch::Set(3),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Keep,
        )
        .await
        .unwrap();
        assert_eq!(replayed.result, first.result);
        let events_after = space
            .record
            .events_from(neha::seq::Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events
            .len();
        assert_eq!(events_after, events_before, "a replay writes no event");
        let recorded = space.record.command(command_id).await.unwrap().unwrap();
        assert_eq!(recorded.actor_id, Some(owner));
    }

    #[tokio::test]
    async fn imported_schema_78_sqlite_archive_can_still_change_concurrency_limits() {
        use neha::role::Role;
        use neha::surface::SpaceLimitPatch;
        use neha_space_api::responses::SpaceLimitsUpdateResult;

        let source = TestSpace::open().await;
        let owner = source
            .plane
            .identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "source-owner",
                "Ada",
                Role::Owner,
            )
            .await
            .expect("the source Space Owner account")
            .id;
        source
            .record(
                Id::new(),
                "imported-limits-owner",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
                json!({}),
            )
            .await;
        let pool =
            sqlx::SqlitePool::connect(&format!("sqlite://{}", source.home.db_path().display()))
                .await
                .unwrap();
        sqlx::query("UPDATE meta SET value = '78' WHERE key = 'min_reader_version'")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;

        let export_dir = tempfile::tempdir().unwrap();
        let archive_path = export_dir.path().join("export.tar.gz");
        let meta = crate::transfer::SpaceExportMeta {
            space_id: source
                .plane
                .store
                .space_scope()
                .parse()
                .expect("the source Space identifier"),
            name: "Source".to_owned(),
            address: String::new(),
            schema_version: neha::schema::SCHEMA_VERSION,
            host_schema_version: crate::server::SPACE_EXPORT_HOST_SCHEMA_VERSION,
        };
        crate::transfer::export_sqlite_snapshot(
            &source.home.db_path(),
            &source.home.blobs_dir(),
            &meta,
            &archive_path,
        )
        .await
        .expect("the schema 78 Space exports");
        let archive = std::fs::read(&archive_path).unwrap();

        let holder = tempfile::tempdir().unwrap();
        let imported_home = holder.path().join("imported");
        crate::transfer::import_sqlite_archive(
            &imported_home,
            archive.as_slice(),
            Id::new(),
            "neha-host:imported-owner",
            "Imported",
        )
        .await
        .expect("the schema 78 Space imports");
        let home = crate::home::Home::open(&imported_home).unwrap();
        let db_path = home.db_path();
        let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        let min_reader: String =
            sqlx::query_scalar("SELECT value FROM meta WHERE key = 'min_reader_version'")
                .fetch_one(&pool)
                .await
                .unwrap();
        pool.close().await;
        assert_eq!(
            min_reader, "78",
            "a schema 78 archive keeps its reader floor after import"
        );

        let imported = TestSpace::builder().open_home(home, holder).await;
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: Role::Owner,
        };
        let imported_context = imported.context();
        let updated = space_limits_update(
            &imported_context.accounts_env(),
            &account,
            Id::new(),
            "imported-limits".to_owned(),
            SpaceLimitPatch::Set(4),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Keep,
        )
        .await
        .expect("a restored schema 78 SQLite Space may still change limits");
        let result: SpaceLimitsUpdateResult = serde_json::from_value(updated.result).unwrap();
        assert_eq!(result.limits.max_concurrent_runs_per_bot.value, 4);
    }

    #[tokio::test]
    async fn raising_concurrency_limit_wakes_parked_running_main_and_skips_queued_when_live() {
        use neha::surface::SpaceLimitPatch;

        let space = TestSpace::builder()
            .limits(neha::config::LimitsConfig {
                max_concurrent_runs_per_bot: 1,
                ..neha::config::LimitsConfig::default()
            })
            .live_runs()
            .open()
            .await;
        let (owner, _, _) = seed_space_limits_users(&space).await;
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "space-limits-bot",
                vec![
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        let run = space.queue_run_for_test(bot, chat, owner);
        {
            let mut state = space.state.write().unwrap();
            state.runs.get_mut(&run).unwrap().status = RunStatus::Running;
        }

        // Without a live Run queue the handler falls back to `outcome.queued`;
        // a parked Running Main Run must be included for its Bot to wake.
        let fallback_context = space.context();
        let fallback = space_limits_update(
            &fallback_context.accounts_env(),
            &account,
            Id::new(),
            "raise-parked-running".to_owned(),
            SpaceLimitPatch::Set(2),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Keep,
        )
        .await
        .unwrap();
        assert!(
            fallback.queued.contains(&bot),
            "a parked Running Run wakes its Bot through the fallback queue: {:?}",
            fallback.queued
        );
        assert_eq!(
            space.plane.runs.bot_lanes_for_test(),
            0,
            "the fallback path leaves waking to the caller"
        );

        // With a live Run queue the handler wakes lanes directly; queueing the
        // Bot again would let enqueue_deps wake every lane by UUID and undo
        // the FIFO wake.
        let wake_context = space
            .context_builder()
            .run_wake(Some(Arc::new(space.deps().clone())))
            .build();
        let live = space_limits_update(
            &wake_context.accounts_env(),
            &account,
            Id::new(),
            "raise-live".to_owned(),
            SpaceLimitPatch::Set(3),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Keep,
        )
        .await
        .unwrap();
        assert!(
            live.queued.is_empty(),
            "a live Run queue owns the wake and outcome.queued stays empty: {:?}",
            live.queued
        );
        assert_eq!(
            space.plane.runs.bot_lanes_for_test(),
            1,
            "raising the limit wakes the parked Running lane directly"
        );
    }

    #[tokio::test]
    async fn lowering_concurrency_limit_without_live_queue_leaves_queued_fallback_empty() {
        use neha::surface::SpaceLimitPatch;

        let space = TestSpace::open().await;
        let (owner, _, _) = seed_space_limits_users(&space).await;
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "space-limits-lower-bot",
                vec![
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        let run = space.queue_run_for_test(bot, chat, owner);
        {
            let mut state = space.state.write().unwrap();
            state.runs.get_mut(&run).unwrap().status = RunStatus::Running;
        }
        let context = space.context();

        let lowered = space_limits_update(
            &context.accounts_env(),
            &account,
            Id::new(),
            "lower-no-live".to_owned(),
            SpaceLimitPatch::Set(2),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Keep,
        )
        .await
        .unwrap();
        assert!(
            lowered.queued.is_empty(),
            "lowering the limit must not queue any Bot without a live Run queue: {:?}",
            lowered.queued
        );

        let raised = space_limits_update(
            &context.accounts_env(),
            &account,
            Id::new(),
            "raise-no-live".to_owned(),
            SpaceLimitPatch::Set(4),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Keep,
        )
        .await
        .unwrap();
        assert_eq!(
            raised.queued,
            vec![bot],
            "raising the limit still lists the affected main Bot through the fallback queue"
        );
    }

    #[tokio::test]
    async fn space_settings_reports_limits_usage_only_to_administrators() {
        use neha::config::SpaceLimitCeilings;
        use neha::surface::SpaceLimitPatch;
        use neha_space_api::responses::SpaceLimitSource;

        let space = TestSpace::builder()
            .limits(neha::config::LimitsConfig {
                max_concurrent_runs_per_bot: 6,
                ..neha::config::LimitsConfig::default()
            })
            .ceilings(SpaceLimitCeilings {
                max_concurrent_runs_per_bot: Some(5),
                ..SpaceLimitCeilings::default()
            })
            .open()
            .await;
        let (owner, _, member) = seed_space_limits_users(&space).await;
        let owner_account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "space-limits-bot",
                vec![
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        let run = space.queue_run_for_test(bot, chat, owner);
        {
            let mut state = space.state.write().unwrap();
            let queued = state.runs.get(&run).expect("queued run").clone();
            for seq in 2..=3 {
                let mut running = queued.clone();
                running.id = Id::new();
                running.seq = neha::seq::Seq::from_i64(seq).unwrap();
                running.status = RunStatus::Running;
                state.runs.insert(running.id, running);
            }
        }
        let owner_view = settings_view(&space, Some(owner_account.id)).await;
        let limits = owner_view.limits.expect("limits are present");
        assert_eq!(limits.max_concurrent_runs_per_bot.value, 5);
        assert_eq!(limits.max_concurrent_runs_per_bot.ceiling, 5);
        assert_eq!(
            limits.max_concurrent_runs_per_bot.source,
            SpaceLimitSource::Config
        );
        assert!(limits.max_concurrent_runs_per_bot.clamped);
        let usage = limits.usage.expect("admins see live usage");
        assert_eq!(usage.running_main, 2);
        assert_eq!(usage.queued_main, 1);

        let member_view = settings_view(&space, Some(member)).await;
        let member_limits = member_view.limits.expect("members see limits");
        assert!(member_limits.usage.is_none(), "members see no usage");
        assert_eq!(member_limits.max_concurrent_runs_per_bot.value, 5);
        let anonymous_view = settings_view(&space, None).await;
        let anonymous_limits = anonymous_view.limits.expect("limits are present");
        assert!(anonymous_limits.usage.is_none());

        // A stored override shows the Space source and lowering below active
        // work reports active_above_limit without touching the Runs.
        let context = space.context();
        let updated = space_limits_update(
            &context.accounts_env(),
            &owner_account,
            Id::new(),
            "limits-lower".to_owned(),
            SpaceLimitPatch::Set(1),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Keep,
        )
        .await
        .unwrap();
        let result: SpaceLimitsUpdateResult = serde_json::from_value(updated.result).unwrap();
        assert!(result.active_above_limit);
        assert_eq!(
            result.limits.max_concurrent_runs_per_bot.source,
            SpaceLimitSource::Space
        );
        let state = space.state.read().unwrap();
        let active = state
            .runs
            .values()
            .filter(|run| run.bot == bot && run.status == RunStatus::Running)
            .count();
        assert_eq!(active, 2, "lowering the limit never interrupts active Runs");
    }

    #[tokio::test]
    async fn parked_running_runs_leave_active_concurrency_when_a_pump_is_live() {
        use neha::config::LimitsConfig;
        use neha::surface::{RunList, RunListResult, SpaceLimitPatch};

        let space = TestSpace::builder()
            .limits(LimitsConfig {
                max_concurrent_runs_per_bot: 2,
                ..LimitsConfig::default()
            })
            .live_runs()
            .open()
            .await;
        let (owner, _, _) = seed_space_limits_users(&space).await;
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "parked-concurrency-bot",
                vec![
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        let queued = space.queue_run_for_test(bot, chat, owner);
        {
            let mut state = space.state.write().unwrap();
            let queued_view = state.runs.get(&queued).expect("queued run").clone();
            for seq in 2..=3 {
                let mut running = queued_view.clone();
                running.id = Id::new();
                running.seq = neha::seq::Seq::from_i64(seq).unwrap();
                running.status = RunStatus::Running;
                state.runs.insert(running.id, running);
            }
        }

        // Without a live Run pump, Running status is the only executing signal.
        let idle_context = space.context();
        let idle_view: SpaceSettings = serde_json::from_value(
            space_settings(&idle_context.accounts_env(), Some(owner))
                .await
                .unwrap()
                .result,
        )
        .unwrap();
        let idle_usage = idle_view
            .limits
            .expect("limits")
            .usage
            .expect("admin usage");
        assert_eq!(idle_usage.running_main, 2);
        assert_eq!(idle_usage.queued_main, 1);
        let idle_list: RunListResult = serde_json::from_value(
            crate::commands::runs::run_list(
                &idle_context.runs_env(),
                &account,
                RunList {
                    bot: Some(bot),
                    ..RunList::default()
                },
            )
            .await
            .unwrap()
            .result,
        )
        .unwrap();
        let idle_concurrency = idle_list.concurrency.expect("concurrency");
        assert_eq!(idle_concurrency.active_main, 2);
        assert_eq!(idle_concurrency.queued_main, 1);
        let idle_update: SpaceLimitsUpdateResult = serde_json::from_value(
            space_limits_update(
                &idle_context.accounts_env(),
                &account,
                Id::new(),
                "lower-idle".to_owned(),
                SpaceLimitPatch::Set(1),
                SpaceLimitPatch::Keep,
                SpaceLimitPatch::Keep,
            )
            .await
            .unwrap()
            .result,
        )
        .unwrap();
        assert!(idle_update.active_above_limit);

        // With a live pump and no pump executing those Runs, they are parked:
        // they occupy the lane queue, not a concurrency slot.
        let pumped_context = space
            .context_builder()
            .run_wake(Some(Arc::new(space.deps().clone())))
            .build();
        let pumped_view: SpaceSettings = serde_json::from_value(
            space_settings(&pumped_context.accounts_env(), Some(owner))
                .await
                .unwrap()
                .result,
        )
        .unwrap();
        let pumped_usage = pumped_view
            .limits
            .expect("limits")
            .usage
            .expect("admin usage");
        assert_eq!(pumped_usage.running_main, 0);
        assert_eq!(pumped_usage.queued_main, 3);
        let pumped_list: RunListResult = serde_json::from_value(
            crate::commands::runs::run_list(
                &pumped_context.runs_env(),
                &account,
                RunList {
                    bot: Some(bot),
                    ..RunList::default()
                },
            )
            .await
            .unwrap()
            .result,
        )
        .unwrap();
        let pumped_concurrency = pumped_list.concurrency.expect("concurrency");
        assert_eq!(pumped_concurrency.active_main, 0);
        assert_eq!(pumped_concurrency.queued_main, 3);
        let pumped_update: SpaceLimitsUpdateResult = serde_json::from_value(
            space_limits_update(
                &pumped_context.accounts_env(),
                &account,
                Id::new(),
                "lower-pumped".to_owned(),
                SpaceLimitPatch::Set(1),
                SpaceLimitPatch::Keep,
                SpaceLimitPatch::Keep,
            )
            .await
            .unwrap()
            .result,
        )
        .unwrap();
        assert!(!pumped_update.active_above_limit);
        let usage = pumped_update.limits.usage.expect("usage");
        assert_eq!(usage.running_main, 0);
        assert_eq!(usage.queued_main, 3);
    }
}
