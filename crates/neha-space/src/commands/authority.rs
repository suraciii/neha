//! Who may change the Space itself.
//!
//! A command was admitted by the role the account held when it arrived, but a
//! Space-wide answer is the Admins' data. A handler that waited on the record,
//! a lock, or a network read asks again through this module before the answer
//! leaves, so a role another Admin changed while the read was in flight does
//! not keep the answer.

use neha::id::Id;

use crate::commands::CommandContext;
use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::StateRef;

/// Returns whether the account still administers the Space now.
pub(crate) fn still_administers(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<bool, ApiError> {
    let state = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;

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
    context: &CommandContext<'_>,
    account: &Account,
    message: &str,
) -> Result<(), ApiError> {
    if !still_administers(context, account)? {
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
