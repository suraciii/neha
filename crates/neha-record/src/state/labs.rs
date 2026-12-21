//! Experimental (`Labs`) feature flag overrides persisted in the Space Record.
//!
//! Overrides are keyed by `(scope, user_id, flag_key)` where `user_id` is
//! `None` for Space-wide toggles and `Some(user)` for per-User toggles.
//! Retired flag keys that no longer appear in `FeatureFlag::ALL` remain
//! accepted during replay so historical Records never fail to load.

use neha::flags::{LabsOverride, LabsScope};
use neha::record::{Author, Event, LabsFlagSet};

use super::*;

/// Applies `neha.labs.set` to Space state.
///
/// Enforces:
/// - `Author::User(author)` must exist in the Space.
/// - `LabsScope::User` may only target `Some(author)`.
/// - `LabsScope::Space` requires `user.is_none()` and `author` administering
///   the Space (`Role::Owner | Role::Admin`).
/// - Does NOT reject unknown/retired flag keys so upgrades remain replay-safe.
pub(super) fn apply_set<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: LabsFlagSet,
) -> Result<(), String> {
    let Author::User(author) = event.author else {
        return Err("a Labs override is written by a User".to_owned());
    };
    let Some(user_view) = state.user(&author) else {
        return Err("a Labs override belongs to an existing User".to_owned());
    };
    match data.scope {
        LabsScope::User => {
            if data.user != Some(author) {
                return Err("a User changes only their own Labs overrides".to_owned());
            }
        }
        LabsScope::Space => {
            if data.user.is_some() {
                return Err("a Space-scoped Labs override must not name a user".to_owned());
            }
            if !user_view.role.administers() {
                return Err(
                    "only the Space Owner or an Admin changes Space-scoped Labs overrides"
                        .to_owned(),
                );
            }
        }
    }

    let key = (data.scope, data.user, data.key);
    match data.enabled {
        Some(enabled) => {
            state.insert_labs_override(
                key,
                LabsOverrideRecord {
                    enabled,
                    updated_seq: event.seq.as_i64(),
                },
            );
        }
        None => {
            state.remove_labs_override(&key);
        }
    }
    Ok(())
}

impl State {
    /// Returns the persisted Space-scoped Labs override for `key`, if set.
    #[must_use]
    pub fn space_lab_override(&self, key: &str) -> Option<bool> {
        self.labs_overrides
            .get(&(LabsScope::Space, None, key.to_owned()))
            .map(|row| row.enabled)
    }

    /// Returns the persisted User-scoped Labs override for `(user, key)`, if set.
    #[must_use]
    pub fn user_lab_override(&self, user: Id, key: &str) -> Option<bool> {
        self.labs_overrides
            .get(&(LabsScope::User, Some(user), key.to_owned()))
            .map(|row| row.enabled)
    }

    /// Resolves the [`LabsOverride`] pair for `(user, key)` from persisted state.
    #[must_use]
    pub fn labs_override_for(&self, user: Id, key: &str) -> LabsOverride {
        LabsOverride {
            space_enabled: self.space_lab_override(key),
            user_enabled: self.user_lab_override(user, key),
        }
    }
}
