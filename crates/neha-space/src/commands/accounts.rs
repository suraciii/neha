//! The Account commands: the Space's Users and roles, invitations,
//! Authenticators, sessions, the password, and the Space's settings.
//!
//! Identity-backed commands replay through the identity store. Role and
//! Space settings commands record their events and results in the Space
//! store. Each handler validates the caller and returns what the client
//! should see; a command that is already recorded answers from its store.

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, Event, EventDraft, EventKind};
use serde_json::{Value, json};

use crate::authenticator;
use crate::identity::Account;
use crate::server::{ApiError, identity_error};
use crate::state::{InvitationView, State, UserView};

use super::{
    CommandContext, Outcome, append, json_error, read, recorded_outcome, replay_owned,
    require_still_administers,
};

/// Returns the Space's Users in the order they joined.
fn members(state: &State) -> Vec<&UserView> {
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

/// Whether the record currently gives this account the Space Owner role.
fn owns_space(state: crate::state::StateRef<'_>, account: Id) -> Result<bool, ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    Ok(state
        .users
        .get(&account)
        .is_some_and(|user| user.role.owns()))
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

/// Returns an invitation's view.
fn invitation_view(invitation: crate::identity::Invitation) -> Result<InvitationView, ApiError> {
    let created_at = neha::time::Timestamp::from_microseconds(invitation.created_at)
        .ok_or_else(|| ApiError::internal("an invitation has an invalid created time"))?;
    let expires_at = neha::time::Timestamp::from_microseconds(invitation.expires_at)
        .ok_or_else(|| ApiError::internal("an invitation has an invalid expiry"))?;

    Ok(InvitationView {
        id: invitation.id,
        label: invitation.label,
        created_at,
        expires_at,
    })
}

/// Rejects a recorded answer that belongs to another account.
fn recorded_owner(result: &Value, account: &Account) -> Result<(), ApiError> {
    let owner = result
        .get("user")
        .and_then(Value::as_str)
        .and_then(|owner| owner.parse::<Id>().ok());
    if owner != Some(account.id) {
        return Err(ApiError::forbidden(
            "a recorded command belongs to another User",
        ));
    }

    Ok(())
}

/// Appends the event a change still owes, and forgets the notice.
///
/// The change's transaction chose the event command, so a retry after a crash
/// appends the same event instead of another one. A notice is present only
/// until its event is in the record; a start replays what a crash left.
async fn finish_invitation_notice(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    notice: Option<Id>,
) -> Result<Vec<Event>, ApiError> {
    let Some(event_command) = notice else {
        return Ok(Vec::new());
    };
    let appended = append(
        context.store,
        context.state,
        event_command,
        format!("invitation-notice:{command_id}"),
        vec![EventDraft::new(
            EventKind::InvitationChanged,
            Author::User(account.id),
            json!({}),
        )],
        None,
        None,
    )
    .await?;
    context
        .identity
        .clear_notice(command_id)
        .await
        .map_err(identity_error)?;

    Ok(appended.events)
}

/// The answer an earlier run of this command recorded, so a retry repeats
/// none of the handler's own effects. The transaction checks again.
async fn replayed(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: &str,
) -> Result<Option<Outcome>, ApiError> {
    let Some(answer) = context
        .identity
        .recorded_answer(command_id, fingerprint, account.id)
        .await
        .map_err(identity_error)?
    else {
        return Ok(None);
    };
    recorded_owner(&answer, account)?;

    Ok(Some(Outcome {
        committed: None,
        result: answer,
        queued: Vec::new(),
        events: Vec::new(),
    }))
}

/// Starts the caller's Authenticator: a new seed, sealed at rest, which one
/// code confirms. The answer carries the seed once, as the URI a QR code
/// carries and as text; a retry answers from the record without it.
pub(super) async fn authenticator_start(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: &str,
) -> Result<Outcome, ApiError> {
    if let Some(replay) = replayed(context, account, command_id, fingerprint).await? {
        return Ok(replay);
    }
    let seed = authenticator::seed();
    let sealed = context
        .secrets
        .seal(&seed)
        .map_err(|_| ApiError::internal("cannot seal the seed"))?;
    let (result, made) = match context
        .identity
        .set_authenticator_for_command(command_id, fingerprint, account.id, &sealed)
        .await
        .map_err(identity_error)?
    {
        crate::identity::AuthenticatorStarted::Made => {
            context.authenticators.clear_confirmation(account.id).await;
            let secret = authenticator::base32(&seed);
            (
                json!({
                    "uri": authenticator::otpauth_uri(&account.display_name, &secret),
                    "secret": secret,
                    "algorithm": "SHA1",
                    "digits": authenticator::DIGITS,
                    "period": authenticator::PERIOD_SECS,
                }),
                true,
            )
        }
        crate::identity::AuthenticatorStarted::Kept => {
            return Err(ApiError::conflict(
                "this account already has an Authenticator; remove it with a code before adding another",
            ));
        }
        crate::identity::AuthenticatorStarted::Recorded { answer } => (answer, false),
    };
    if made {
        tracing::info!(
            target: "neha::security",
            event = "security.authenticator.started",
            account = %account.id,
            "a User started an Authenticator"
        );
    }

    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Returns the caller's sealed seed and its opened bytes, when the seed is
/// in the state the caller asks for: waiting for confirmation, or confirmed.
async fn open_seed(
    context: &CommandContext<'_>,
    account: &Account,
    confirmed: bool,
) -> Result<(Vec<u8>, Vec<u8>), ApiError> {
    let (sealed, is_confirmed) = context
        .identity
        .authenticator(account.id)
        .await
        .map_err(identity_error)?
        .ok_or_else(|| {
            ApiError::not_found(if confirmed {
                "this account has no Authenticator"
            } else {
                "no Authenticator waits for a code; start one first"
            })
        })?;
    if is_confirmed != confirmed {
        return Err(ApiError::conflict(if confirmed {
            "this Authenticator is already on"
        } else {
            "this Authenticator is already on; remove it to add another"
        }));
    }
    let seed = context
        .secrets
        .open(&sealed)
        .map_err(|_| ApiError::internal("cannot open the seed"))?;

    Ok((sealed, seed))
}

/// The refusal a wrong code earns: the same words a wrong password earns.
fn wrong_code() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
        "invalid credentials",
    )
}

/// The refusal a spent allowance of codes earns.
fn too_many_codes() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::RateLimited,
        "too many wrong codes; try again later",
    )
}

/// The time step the code matches, or the refusal a wrong code earns.
fn code_step(
    seed: &[u8],
    code: &str,
    operation: &'static str,
    account: Id,
) -> Result<u64, ApiError> {
    match authenticator::matches(seed, code, authenticator::unix_now()) {
        Some(step) => Ok(step),
        None => {
            authenticator::log_refusal(operation, account);
            Err(wrong_code())
        }
    }
}

/// Confirms the caller's waiting seed with one code, which turns the
/// Authenticator on. The attempt is counted before the code is checked, and
/// five wrong codes end the attempts for a while.
pub(super) async fn authenticator_confirm(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: &str,
    code: &str,
) -> Result<Outcome, ApiError> {
    if let Some(replay) = replayed(context, account, command_id, fingerprint).await? {
        return Ok(replay);
    }
    if !context
        .authenticators
        .reserve_confirmation(account.id)
        .await
    {
        return Err(too_many_codes());
    }
    let (sealed, seed) = open_seed(context, account, false).await?;
    let step = code_step(&seed, code, "confirm", account.id)?;
    let result = match context
        .identity
        .confirm_authenticator_for_command(command_id, fingerprint, account.id, &sealed, step)
        .await
        .map_err(identity_error)?
    {
        crate::identity::AuthenticatorChange::Changed { answer } => {
            context.authenticators.clear_confirmation(account.id).await;
            tracing::info!(
                target: "neha::security",
                event = "security.authenticator.enabled",
                account = %account.id,
                "a User turned on an Authenticator"
            );
            answer
        }
        crate::identity::AuthenticatorChange::Recorded { answer } => {
            recorded_owner(&answer, account)?;
            answer
        }
        crate::identity::AuthenticatorChange::Absent => {
            return Err(ApiError::not_found(
                "no Authenticator waits for a code; start one first",
            ));
        }
    };

    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Removes the caller's Authenticator with one code, so a stolen session
/// cannot switch it off.
pub(super) async fn authenticator_remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: &str,
    code: &str,
) -> Result<Outcome, ApiError> {
    if let Some(replay) = replayed(context, account, command_id, fingerprint).await? {
        return Ok(replay);
    }
    if !context
        .authenticators
        .reserve_confirmation(account.id)
        .await
    {
        return Err(too_many_codes());
    }
    let (sealed, seed) = open_seed(context, account, true).await?;
    let step = code_step(&seed, code, "remove", account.id)?;
    let result = match context
        .identity
        .remove_authenticator_for_command(
            command_id,
            fingerprint,
            account.id,
            account.id,
            Some(&sealed),
            Some(step),
        )
        .await
        .map_err(identity_error)?
    {
        crate::identity::AuthenticatorChange::Changed { answer } => {
            context.authenticators.clear_confirmation(account.id).await;
            tracing::info!(
                target: "neha::security",
                event = "security.authenticator.removed",
                account = %account.id,
                "a User removed an Authenticator"
            );
            answer
        }
        crate::identity::AuthenticatorChange::Recorded { answer } => {
            recorded_owner(&answer, account)?;
            answer
        }
        crate::identity::AuthenticatorChange::Absent => {
            return Err(ApiError::not_found("this account has no Authenticator"));
        }
    };

    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Removes another User's Authenticator; only the Space Owner or an Admin
/// may, it needs no code, and a User's own is removed with one. A retry
/// answers from the record, so it never removes a seed added since.
pub(super) async fn authenticator_reset(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: &str,
    user: Id,
) -> Result<Outcome, ApiError> {
    if !account.administers() {
        return Err(ApiError::forbidden(
            "only the Space Owner or an Admin resets an Authenticator",
        ));
    }
    if user == account.id {
        return Err(ApiError::invalid_argument(
            "remove your own Authenticator with a code",
        ));
    }
    let result = match context
        .identity
        .remove_authenticator_for_command(command_id, fingerprint, account.id, user, None, None)
        .await
        .map_err(identity_error)?
    {
        crate::identity::AuthenticatorChange::Changed { answer } => {
            context.authenticators.clear_confirmation(user).await;
            tracing::info!(
                target: "neha::security",
                event = "security.authenticator.reset",
                account = %account.id,
                user = %user,
                "an Admin reset a User's Authenticator"
            );
            answer
        }
        crate::identity::AuthenticatorChange::Recorded { answer } => {
            recorded_owner(&answer, account)?;
            answer
        }
        crate::identity::AuthenticatorChange::Absent => json!({
            "user": account.id.to_string(),
            "target": user.to_string(),
            "enabled": false,
        }),
    };

    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Makes an invitation link that admits one new User as a Member.
///
/// The identity transaction that makes the invitation also records the
/// command's answer, and only the call that made the invitation learns the
/// secret. A retry answers from the record and makes nothing. The other
/// pending invitations stay.
pub(super) async fn invitation_create(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    label: &str,
) -> Result<Outcome, ApiError> {
    let created = context
        .identity
        .create_invitation_for_command(
            command_id,
            &fingerprint,
            account.id,
            account.administers(),
            label,
        )
        .await
        .map_err(identity_error)?;
    match created {
        crate::identity::InvitationCreated::Made {
            secret,
            answer,
            notice,
            ..
        } => {
            let events =
                finish_invitation_notice(context, account, command_id, Some(notice)).await?;
            let mut result = answer;
            result["secret"] = json!(secret);

            Ok(Outcome {
                committed: events.last().map(|event| event.seq),
                result,
                queued: Vec::new(),
                events,
            })
        }
        crate::identity::InvitationCreated::Recorded { answer, notice } => {
            recorded_owner(&answer, account)?;
            let events = finish_invitation_notice(context, account, command_id, notice).await?;

            Ok(Outcome {
                committed: events.last().map(|event| event.seq),
                result: answer,
                queued: Vec::new(),
                events,
            })
        }
    }
}

/// Lists the invitations that still admit one User.
pub(super) async fn invitation_list(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    if !account.administers() {
        return Err(ApiError::forbidden(
            "only the Space Owner or an Admin sees the invitations",
        ));
    }
    let invitations = context
        .identity
        .invitations()
        .await
        .map_err(identity_error)?;
    let views = invitations
        .into_iter()
        .map(invitation_view)
        .collect::<Result<Vec<_>, _>>()?;

    read(context.state, |_| Ok(json!(views)))
}

/// Lists the clients signed in as the caller.
pub(super) async fn session_list(
    context: &CommandContext<'_>,
    account: &Account,
    current: Id,
) -> Result<Outcome, ApiError> {
    let sessions = context
        .identity
        .sessions(account.id)
        .await
        .map_err(identity_error)?;
    let views = sessions
        .into_iter()
        .map(|session| crate::state::SessionView {
            id: session.id,
            kind: session.kind,
            name: session.name,
            created_at: session.created_at,
            last_seen: session.last_seen,
            current: session.id == current,
        })
        .collect::<Vec<_>>();

    read(context.state, |_| Ok(json!(views)))
}

/// Ends one of the caller's sessions.
pub(super) async fn session_revoke(
    context: &CommandContext<'_>,
    account: &Account,
    caller: Id,
    command_id: Id,
    fingerprint: String,
    session: Id,
) -> Result<Outcome, ApiError> {
    let answer = context
        .identity
        .revoke_session_for_command(command_id, &fingerprint, account.id, caller, session)
        .await
        .map_err(identity_error)?;
    recorded_owner(&answer, account)?;
    if let Some(id) = answer
        .get("session")
        .and_then(|id| id.as_str())
        .and_then(|text| text.parse::<Id>().ok())
    {
        let _ = context.revocations.send(id);
    }

    Ok(Outcome {
        committed: None,
        result: answer,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Ends every session of the caller.
pub(super) async fn session_revoke_all(
    context: &CommandContext<'_>,
    account: &Account,
    caller: Id,
    command_id: Id,
    fingerprint: String,
) -> Result<Outcome, ApiError> {
    let answer = context
        .identity
        .revoke_all_sessions_for_command(command_id, &fingerprint, account.id, caller)
        .await
        .map_err(identity_error)?;
    recorded_owner(&answer, account)?;
    broadcast_revoked(context, &answer);

    Ok(Outcome {
        committed: None,
        result: answer,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Changes the caller's password, ending its other sessions.
pub(super) async fn password_change(
    context: &CommandContext<'_>,
    account: &Account,
    current_session: Id,
    command_id: Id,
    fingerprint: String,
    current: String,
    new: String,
) -> Result<Outcome, ApiError> {
    let answer = context
        .identity
        .change_password_for_command(
            command_id,
            &fingerprint,
            account.id,
            current_session,
            &current,
            &new,
        )
        .await
        .map_err(identity_error)?;
    recorded_owner(&answer, account)?;
    broadcast_revoked(context, &answer);

    Ok(Outcome {
        committed: None,
        result: answer,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Tells every socket whose session the answer revoked.
fn broadcast_revoked(context: &CommandContext<'_>, answer: &Value) {
    let Some(ids) = answer.get("revoked").and_then(|ids| ids.as_array()) else {
        return;
    };
    for id in ids {
        if let Some(id) = id.as_str().and_then(|text| text.parse::<Id>().ok()) {
            let _ = context.revocations.send(id);
        }
    }
}

/// Revokes a pending invitation.
///
/// The identity transaction that removes the invitation also records the
/// command's answer, so a retry answers from the record instead of reporting a
/// success it did not just perform.
pub(super) async fn invitation_revoke(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    invitation: Id,
) -> Result<Outcome, ApiError> {
    let revoked = context
        .identity
        .revoke_invitation_for_command(
            command_id,
            &fingerprint,
            account.id,
            invitation,
            account.administers(),
        )
        .await
        .map_err(identity_error)?;
    match revoked {
        crate::identity::InvitationRevoked::Revoked { answer, notice } => {
            let events =
                finish_invitation_notice(context, account, command_id, Some(notice)).await?;

            Ok(Outcome {
                committed: events.last().map(|event| event.seq),
                result: answer,
                queued: Vec::new(),
                events,
            })
        }
        crate::identity::InvitationRevoked::Recorded { answer, notice } => {
            recorded_owner(&answer, account)?;
            let events = finish_invitation_notice(context, account, command_id, notice).await?;

            Ok(Outcome {
                committed: events.last().map(|event| event.seq),
                result: answer,
                queued: Vec::new(),
                events,
            })
        }
        crate::identity::InvitationRevoked::Absent => {
            Err(ApiError::not_found("no such invitation"))
        }
    }
}

/// Synchronously reconciles the directory after a role Event commits. The
/// caller retries the same command after a failure; its recorded Event is not
/// written twice.
async fn sync_record_directory(context: &CommandContext<'_>) -> Result<(), ApiError> {
    let Some(space_id) = context.auth_mode.space_id() else {
        return Ok(());
    };
    let directory = context
        .auth_mode
        .space_directory()
        .ok_or_else(|| ApiError::internal("this Space has no Settings directory"))?;
    directory
        .sync_record_directory(space_id)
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
    let _roles = context.roles.lock().await;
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
        context.state,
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
    let _roles = context.roles.lock().await;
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
        context.state,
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
        .set_role(account.id, neha::role::Role::Admin)
        .await
        .map_err(identity_error)?;
    context
        .identity
        .set_role(user, neha::role::Role::Owner)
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

/// Changes the Space's settings; only the Space Owner or an Admin may.
#[allow(clippy::too_many_arguments)]
pub(super) async fn space_update(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    welcome_bot: bool,
    standing_work_paused: bool,
    allow_personal_providers: Option<bool>,
) -> Result<Outcome, ApiError> {
    // Role changes take this lock too, so an Admin's demotion cannot land
    // between the check and the append: the projection must accept what the
    // command writes.
    let _roles = context.roles.lock().await;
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
    let allow_personal = match allow_personal_providers {
        Some(value) => value,
        None => context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .allow_personal_providers(),
    };
    let mut payload = json!({
        "welcome_bot": welcome_bot,
        "standing_work_paused": standing_work_paused,
    });
    if allow_personal_providers.is_some() {
        payload["allow_personal_providers"] = json!(allow_personal);
    }
    let draft = EventDraft::new(EventKind::SpaceUpdated, Author::User(account.id), payload);
    let result = json!({
        "welcome_bot": welcome_bot,
        "standing_work_paused": standing_work_paused,
        "allow_personal_providers": allow_personal,
        "user": account.id
    });
    let appended = context
        .store
        .append(
            crate::store::AppendRequest::new(command_id, fingerprint, vec![draft])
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
    let _roles = context.roles.lock().await;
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
        context.state,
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
    let (hosted, your_spaces_url, space_name) = match context.auth_mode.delegated() {
        Some((space_id, auth)) => {
            let root_origin = auth.root_origin(space_id).await.map_err(|message| {
                ApiError::internal(format!("delegated authentication failed: {message}"))
            })?;
            // The name only labels the page, so a directory read failure falls
            // back to `null` instead of failing the settings the form needs.
            let space_name = auth.space_name(space_id).await.ok().flatten();
            (true, root_origin, space_name)
        }
        None => (false, None, None),
    };

    let deployment = super::providers::load_deployment_catalog(context.auth_mode).await;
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
            .and_then(|model| super::selected_default_thinking(model, state.default_thinking));
        Ok(json!({
            "welcome_bot": state.welcome_bot(),
            "standing_work_paused": state.standing_work_paused,
            "allow_personal_providers": state.allow_personal_providers(),
            "default_thinking": default_thinking,
            "default_thinking_preference": state.default_thinking,
            "hosted": hosted,
            "your_spaces_url": your_spaces_url,
            "space_name": space_name,
        }))
    })
}

/// Lists the Users with the Authenticator state the identity store confirms.
pub(super) async fn user_list(context: &CommandContext<'_>) -> Result<Outcome, ApiError> {
    let confirmed = context
        .identity
        .confirmed_authenticators()
        .await
        .map_err(identity_error)?;
    read(context.state, |state| {
        let users: Vec<UserView> = members(state)
            .into_iter()
            .cloned()
            .map(|mut user| {
                user.authenticator = confirmed.contains(&user.id);
                user
            })
            .collect();
        serde_json::to_value(users).map_err(json_error)
    })
}
