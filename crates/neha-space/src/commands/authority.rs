//! Who may change the Space itself.
//!
//! A command was admitted by the role the account held when it arrived, but a
//! Space-wide answer is the Admins' data. A handler that waited on the record,
//! a lock, or a network read asks again through this module before the answer
//! leaves, so a role another Admin changed while the read was in flight does
//! not keep the answer.

use neha::flags::{FeatureFlag, FlagEvaluation, FlagStage, LabsOverride};
use neha::id::Id;
use neha::record::RunOrigin;

use crate::config::DeploymentMode;
use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::{RunView, State, StateAccess as _, StateRef, UserView};

/// Returns the Space's Users in the order they joined.
pub(super) fn members(state: &State) -> impl Iterator<Item = &UserView> {
    state
        .user_order
        .iter()
        .filter_map(|user| state.users.get(user))
}

/// Returns whether a Space is a personal Local deployment.
///
/// Only a Local deployment with at most one User is personal: a second Member
/// turns the Space back into a collaborative one. The member count reads the
/// same projection as the User list.
pub(crate) fn is_solo_local(deployment: DeploymentMode, state: &State) -> bool {
    deployment == DeploymentMode::Local && members(state).nth(1).is_none()
}

/// Returns whether the account still administers the Space now.
pub(crate) fn still_administers(state: StateRef<'_>, account: &Account) -> Result<bool, ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;

    Ok(state
        .users
        .get(&account.id)
        // A Space records every account it admits, so a missing one is a
        // fixture account the record does not seed; it is decided by the role
        // the caller presented.
        .map_or(account.is_admin, |user| user.role.administers()))
}

/// Refuses an answer to an account that no longer administers the Space.
pub(crate) fn require_still_administers(
    state: StateRef<'_>,
    account: &Account,
    message: &str,
) -> Result<(), ApiError> {
    if !still_administers(state, account)? {
        return Err(ApiError::forbidden(message));
    }

    Ok(())
}

/// Returns whether the record currently gives this account the Space Owner role.
pub(crate) fn owns_space(state: StateRef<'_>, account: Id) -> Result<bool, ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    Ok(state
        .users
        .get(&account)
        .is_some_and(|user| user.role.owns()))
}

/// Evaluates one [`FeatureFlag`] for `account` against one captured ruleset
/// and optional Space state snapshot.
pub(super) fn evaluate_flag_with(
    ruleset: &neha::flags::FlagRuleSet,
    state: Option<&State>,
    flag: FeatureFlag,
    account: &Account,
) -> FlagEvaluation {
    let labs = state.map_or_else(LabsOverride::default, |s| {
        s.labs_override_for(account.id, flag.meta().key)
    });
    ruleset.evaluate(flag, labs)
}

/// Evaluates one [`FeatureFlag`] for `account` inside this Space.
pub(crate) fn evaluate_flag(
    state: StateRef<'_>,
    ruleset: &neha::flags::FlagRuleSet,
    flag: FeatureFlag,
    account: &Account,
) -> FlagEvaluation {
    let state = state.read().ok();
    evaluate_flag_with(ruleset, state.as_deref(), flag, account)
}

/// Authoritative backend gate enforcing that `flag` is enabled for `account`.
///
/// - Disabled `Wip` flags return `NotFound` so unfinished work stays invisible.
/// - Disabled `Labs` or `Ops` flags return `Forbidden` (with HTTP wire code
///   `"feature_disabled"`).
pub(crate) fn require_flag(
    state: StateRef<'_>,
    ruleset: &neha::flags::FlagRuleSet,
    flag: FeatureFlag,
    account: &Account,
) -> Result<(), ApiError> {
    let eval = evaluate_flag(state, ruleset, flag, account);
    if eval.enabled {
        return Ok(());
    }
    match flag.meta().stage {
        FlagStage::Wip => Err(ApiError::not_found("not found")),
        FlagStage::Labs { .. } => Err(ApiError::forbidden(
            "this experimental feature is not enabled",
        )
        .with_wire_code("feature_disabled")),
        FlagStage::Ops => {
            Err(ApiError::forbidden("this feature is disabled").with_wire_code("feature_disabled"))
        }
    }
}

/// Checks that `account` may read `group` (a Group or a Board).
pub(crate) fn group_read(state: &State, group: Id, account: Id) -> Result<(), ApiError> {
    if state.is_threaded_container(group) && state.reads_container(group, account) {
        Ok(())
    } else {
        Err(ApiError::not_found("no such Group or Board"))
    }
}

/// Whether the listener's next words may answer this Run's Question.
///
/// Mirrors the typed-send rule in `dispatch/send.rs`: only a foreground User
/// Run (or a BoardTask Run in a threaded container) without a Subagent and not
/// quiet is answered directly. A background Run's Question stays pending for
/// its Card or QuestionDock and never becomes a voice `QuestionDecide` or
/// blocks recorded small talk.
pub(crate) fn question_answerable_by_voice(state: &State, run: &RunView) -> bool {
    let threaded = state.is_threaded_container(run.chat);
    (run.origin == RunOrigin::User || (threaded && run.origin == RunOrigin::BoardTask))
        && run.subagent.is_none()
        && !run.quiet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_owner_owns_the_space() {
        let mut state = neha_record::state::State::default();
        let owner = Id::new();
        let admin = Id::new();
        let stranger = Id::new();
        state.users.insert(
            owner,
            neha_record::state::UserView {
                id: owner,
                display_name: "Owner".to_owned(),
                role: neha::role::Role::Owner,
                authenticator: false,
            },
        );
        state.users.insert(
            admin,
            neha_record::state::UserView {
                id: admin,
                display_name: "Admin".to_owned(),
                role: neha::role::Role::Admin,
                authenticator: false,
            },
        );
        let state = neha_record::state::SharedState::from_state(state);

        assert!(owns_space(&state, owner).unwrap());
        assert!(!owns_space(&state, admin).unwrap());
        assert!(!owns_space(&state, stranger).unwrap());
    }
}
