//! Space Users, roles, ownership, and settings on the Command surface.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use serde_json::{Value, json};

use super::authority::{members, owns_space, require_still_administers};
use crate::error::{ApiError, identity_error};
use crate::identity::Account;
use neha_record::state::{State, UserView};
use neha_space_api::responses::{SpaceQuotasUpdateResult, SpaceSettings, SpaceUpdateResult};

use super::{AccountsEnv, Outcome, append, json_error, read, recorded_outcome, replay_owned};

/// Returns the User list as it will read once `user` takes `role`.
fn members_after_role(state: &State, user: Id, role: neha::role::Role) -> Value {
    let users: Vec<UserView> = members(state)
        .cloned()
        .map(|mut view| {
            if view.id == user {
                view.role = role;
            }
            view
        })
        .collect();

    json!(users)
}

/// Returns the User list as it will read once the Space transfers.
fn members_after_transfer(state: &State, from: Id, to: Id) -> Value {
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

    json!(users)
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
        json!({
            "user": account.id,
            "users": members_after_role(&state, target, role),
        })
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
        json!({
            "user": account.id,
            "users": members_after_transfer(&state, account.id, user),
        })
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
}
