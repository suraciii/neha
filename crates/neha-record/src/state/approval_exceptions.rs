//! Approval exceptions: a User's lasting plain-language rules spanning every
//! Bot.
//!
//! Custom exceptions are stored as rows. The built-in payment exception is
//! implicit while enabled and stored only as its disabled override, so an
//! absent row always reads as the default enabled rule.

use neha::record::{
    ApprovalExceptionAdded, ApprovalExceptionRemoved, ApprovalExceptionToggled, Author,
    BUILTIN_PAYMENTS_EXCEPTION_ID, Event, RuleEffect,
};

use super::*;

/// Returns the User who wrote an approval-exception event, refusing a Bot or
/// a missing User.
fn author_user<S: StateAccess>(state: &S, event: &Event) -> Result<Id, String> {
    let Author::User(author) = event.author else {
        return Err("an approval exception is written by a User".to_owned());
    };
    if state.user(&author).is_none() {
        return Err("an approval exception belongs to an existing User".to_owned());
    }
    Ok(author)
}

/// Adds a custom approval exception for its User.
pub(super) fn apply_added<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: ApprovalExceptionAdded,
) -> Result<(), String> {
    let author = author_user(state, event)?;
    if author != data.user {
        return Err("a User changes only their own approval exceptions".to_owned());
    }
    if data.id == BUILTIN_PAYMENTS_EXCEPTION_ID {
        return Err("the built-in payment exception is not added".to_owned());
    }
    let key = (data.user, data.id.clone());
    if state.stored_approval_exception(&key).is_some() {
        return Err("an approval exception is recorded once".to_owned());
    }
    state.insert_approval_exception(
        key,
        ApprovalExceptionView {
            id: data.id,
            effect: data.effect,
            text: data.text,
            enabled: data.enabled,
            created_at: data.created_at,
        },
    );
    Ok(())
}

/// Removes a stored approval exception.
///
/// A removal that finds no row is an idempotent no-op for replay; commands
/// refuse an unknown identifier before writing the event.
pub(super) fn apply_removed<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: ApprovalExceptionRemoved,
) -> Result<(), String> {
    let author = author_user(state, event)?;
    if author != data.user {
        return Err("a User changes only their own approval exceptions".to_owned());
    }
    state.remove_approval_exception(&(data.user, data.id));
    Ok(())
}

/// Turns one approval exception on or off.
pub(super) fn apply_toggled<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: ApprovalExceptionToggled,
) -> Result<(), String> {
    let author = author_user(state, event)?;
    if author != data.user {
        return Err("a User changes only their own approval exceptions".to_owned());
    }
    if data.id == BUILTIN_PAYMENTS_EXCEPTION_ID {
        if data.enabled {
            // Re-enabling the default removes the override row so an absent
            // row means the same thing on replay, hydration, and transfer.
            state.remove_approval_exception(&(data.user, data.id));
        } else {
            state.insert_approval_exception(
                (data.user, data.id.clone()),
                ApprovalExceptionView {
                    id: data.id,
                    effect: RuleEffect::Ask,
                    text: String::new(),
                    enabled: false,
                    created_at: 0,
                },
            );
        }
        return Ok(());
    }
    let Some(row) = state.stored_approval_exception_mut(&(data.user, data.id)) else {
        return Err("a toggled approval exception must exist".to_owned());
    };
    row.enabled = data.enabled;
    Ok(())
}

impl State {
    /// Returns one User's effective approval exceptions.
    ///
    /// The built-in payment exception comes first, enabled unless the User
    /// turned it off. Custom exceptions follow, ordered by creation time and
    /// then identifier, so every reader lists the same order.
    #[must_use]
    pub fn approval_exceptions_of(&self, user: Id) -> Vec<ApprovalExceptionView> {
        let stored_builtin = self
            .approval_exceptions
            .get(&(user, BUILTIN_PAYMENTS_EXCEPTION_ID.to_owned()));
        let mut exceptions = Vec::with_capacity(1 + self.custom_approval_exception_count(user));
        exceptions.push(ApprovalExceptionView {
            id: BUILTIN_PAYMENTS_EXCEPTION_ID.to_owned(),
            effect: RuleEffect::Ask,
            text: String::new(),
            enabled: stored_builtin.is_none_or(|row| row.enabled),
            created_at: 0,
        });
        let mut custom = self
            .approval_exceptions
            .iter()
            .filter(|((owner, id), _)| {
                *owner == user && id.as_str() != BUILTIN_PAYMENTS_EXCEPTION_ID
            })
            .map(|(_, row)| row.clone())
            .collect::<Vec<_>>();
        custom.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        exceptions.extend(custom);
        exceptions
    }

    /// Returns how many custom approval exceptions one User stores,
    /// including disabled ones.
    #[must_use]
    pub fn custom_approval_exception_count(&self, user: Id) -> usize {
        self.approval_exceptions
            .keys()
            .filter(|(owner, id)| *owner == user && id.as_str() != BUILTIN_PAYMENTS_EXCEPTION_ID)
            .count()
    }

    /// Returns the stored row for one User's approval exception, if one exists.
    #[must_use]
    pub fn approval_exception_row(&self, user: Id, id: &str) -> Option<&ApprovalExceptionView> {
        self.approval_exceptions.get(&(user, id.to_owned()))
    }

    /// Returns whether `id` names the built-in payment exception or a stored
    /// custom approval exception.
    #[must_use]
    pub fn has_approval_exception(&self, user: Id, id: &str) -> bool {
        id == BUILTIN_PAYMENTS_EXCEPTION_ID
            || self
                .approval_exceptions
                .contains_key(&(user, id.to_owned()))
    }
}
