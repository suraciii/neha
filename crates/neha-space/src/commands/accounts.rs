//! Space Users, roles, ownership, and settings on the Command surface.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use serde_json::{Value, json};

use super::authority::{owns_space, require_still_administers};
use super::responses::SpaceSettings;
use crate::error::{ApiError, identity_error};
use crate::identity::Account;
use neha_record::state::{State, UserView};

use super::{CommandContext, Outcome, append, json_error, read, recorded_outcome, replay_owned};

/// Returns the Space's Users in the order they joined.
pub(super) fn members(state: &State) -> Vec<&UserView> {
    state
        .user_order
        .iter()
        .filter_map(|user| state.users.get(user))
        .collect()
}

/// Returns the User list as it will read once `user` takes `role`.
fn members_after_role(state: &State, user: Id, role: neha::role::Role) -> Value {
    let users: Vec<UserView> = members(state)
        .into_iter()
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
        .into_iter()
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
async fn sync_record_directory(context: &CommandContext<'_>) -> Result<(), ApiError> {
    context
        .directory
        .sync_record_directory(context.space_id)
        .await
        .map_err(ApiError::from)
}

/// Changes a User's role; only the Space Owner may.
pub(super) async fn user_set_role(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    user: Id,
    role: neha::role::Role,
) -> Result<Outcome, ApiError> {
    let _roles = context.locks.roles().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        sync_record_directory(context).await?;
        return Ok(outcome);
    }
    if !owns_space(context.state, account.id)? {
        return Err(ApiError::forbidden("only the Space Owner changes a role"));
    }
    if role.owns() {
        return Err(ApiError::invalid_argument(
            "ownership moves only by transfer",
        ));
    }
    let target = {
        let state = context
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
    if !context.delegated_member_active(target).await? {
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
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        json!({
            "user": account.id,
            "users": members_after_role(&state, target, role),
        })
    };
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
        sync_record_directory(context).await?;
        return recorded_outcome(context.store, command_id).await;
    }
    context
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
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    user: Id,
) -> Result<Outcome, ApiError> {
    let _roles = context.locks.roles().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        sync_record_directory(context).await?;
        return Ok(outcome);
    }
    if !owns_space(context.state, account.id)? {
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
        .directory
        .lock_space_transfer(context.space_id)
        .await
        .map_err(ApiError::from)?;
    // A Host removal may have committed `left_at` before this Space finished
    // disposing the Membership. Never transfer to an Account that can no
    // longer sign in here.
    if !context.delegated_member_active(user).await? {
        return Err(ApiError::not_found("no such User"));
    }
    let draft = EventDraft::new(
        EventKind::UserTransferred,
        Author::User(account.id),
        json!({"to": user}),
    );
    let result = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        json!({
            "user": account.id,
            "users": members_after_transfer(&state, account.id, user),
        })
    };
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
        context
            .directory
            .sync_record_directory_locked(context.space_id, transfer_lock)
            .await
            .map_err(ApiError::from)?;
        return recorded_outcome(context.store, command_id).await;
    }
    context
        .identity
        .set_role(account.id, neha::role::Role::Admin)
        .await
        .map_err(identity_error)?;
    context
        .identity
        .set_role(user, neha::role::Role::Owner)
        .await
        .map_err(identity_error)?;
    context
        .directory
        .sync_record_directory_locked(context.space_id, transfer_lock)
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
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    _welcome_bot: Option<bool>,
    standing_work_paused: Option<bool>,
    allow_personal_providers: Option<bool>,
) -> Result<Outcome, ApiError> {
    // Role changes take this lock too, so an Admin's demotion cannot land
    // between the check and the append: the projection must accept what the
    // command writes.
    let _roles = context.locks.roles().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // The account's role was read before this lock; the role that admits the
    // command must be the role that writes it, so a demotion that landed
    // while the lock was taken refuses here rather than records an event the
    // projection would reject on the next start.
    require_still_administers(
        context,
        account,
        "only the Space Owner or an Admin changes the Space's settings",
    )?;
    // The role lock covers both the state read and the append, so two Admins
    // patching different settings cannot each read the old value and lose one
    // change.
    let (standing_work_paused, allow_personal) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            standing_work_paused.unwrap_or(state.standing_work_paused),
            allow_personal_providers.unwrap_or(state.allow_personal_providers()),
        )
    };
    let mut payload = json!({
        "welcome_bot": true,
        "standing_work_paused": standing_work_paused,
    });
    if allow_personal_providers.is_some() {
        payload["allow_personal_providers"] = json!(allow_personal);
    }
    let draft = EventDraft::new(EventKind::SpaceUpdated, Author::User(account.id), payload);
    let result = json!({
        "welcome_bot": true,
        "standing_work_paused": standing_work_paused,
        "allow_personal_providers": allow_personal,
        "user": account.id
    });
    let appended = context
        .store
        .append(
            neha_record_sql::store::AppendRequest::new(command_id, fingerprint, vec![draft])
                .with_result(result.clone())
                .with_at(context.expiry.clock().now()),
        )
        .await
        .map_err(super::store_error)?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Changes the Space's Desktop quotas; only the Space Owner or an Admin may.
pub(super) async fn space_quotas_update(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    desktops_per_user: u32,
    desktops_per_space: u32,
) -> Result<Outcome, ApiError> {
    // Role changes take this lock too, so an Admin's demotion cannot land
    // between the check and the append.
    let _roles = context.locks.roles().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    require_still_administers(
        context,
        account,
        "only the Space Owner or an Admin changes the Space's settings",
    )?;
    if desktops_per_user == 0 || desktops_per_space == 0 {
        return Err(ApiError::invalid_argument(
            "Desktop quotas must be at least 1",
        ));
    }
    if desktops_per_user > desktops_per_space {
        return Err(ApiError::invalid_argument(
            "the per-User Desktop quota cannot exceed the per-Space quota",
        ));
    }
    let draft = EventDraft::new(
        EventKind::SpaceQuotasUpdated,
        Author::User(account.id),
        json!({
            "desktops_per_user": desktops_per_user,
            "desktops_per_space": desktops_per_space,
        }),
    );
    let result = json!({
        "desktops_per_user": desktops_per_user,
        "desktops_per_space": desktops_per_space,
        "user": account.id,
    });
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

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Reads the Space settings a client may see.
pub(super) async fn space_settings(context: &CommandContext<'_>) -> Result<Outcome, ApiError> {
    // A subdomain Space needs the root it signs in at. A SingleOrigin Space
    // is its own root, so the client's own origin is the answer and no
    // listener address is sent to a remote client.
    let your_spaces_url = if matches!(
        context.config.policy.address_mode,
        crate::config::AddressMode::Subdomain { .. }
    ) {
        context
            .authority
            .root_origin(context.space_id)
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
        .authority
        .space_name(context.space_id)
        .await
        .ok()
        .flatten();

    let deployment = super::providers::load_deployment_catalog(context.delegated_models()).await;
    let policy = context.store.quota_policy().await.unwrap_or_default();

    read(context.state, |state| {
        let effective_default_id =
            super::providers::effective_space_default_model_id(state, &policy, deployment.as_ref());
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
            standing_work_paused: state.standing_work_paused,
            allow_personal_providers: state.allow_personal_providers(),
            default_thinking,
            default_thinking_preference: state.default_thinking,
            hosted: context.deployment != crate::config::DeploymentMode::Local,
            your_spaces_url,
            space_name,
            space_id: None,
            solo_local: Some(super::space_info::is_solo_local(context.deployment, state)),
        })
        .map_err(json_error)
    })
}

/// Lists the Space's Users and their recorded roles.
///
/// Account-security metadata belongs to the Control Plane's `/api/space/members`.
pub(super) async fn user_list(context: &CommandContext<'_>) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        let users: Vec<UserView> = members(state).into_iter().cloned().collect();
        serde_json::to_value(users).map_err(json_error)
    })
}
