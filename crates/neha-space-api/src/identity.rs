//! Space-local projected Membership identity wire shape.

use neha::id::Id;
use neha::role::Role;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One Account's projected Membership in this Space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "identity.ts")]
pub struct Account {
    /// The Space-local Account identifier.
    pub id: Id,
    /// The Membership's display name.
    pub display_name: String,
    /// Whether the Membership administers the Space.
    pub is_admin: bool,
    /// The role the Membership holds in this Space.
    pub role: Role,
}

impl Account {
    /// Returns whether this Account administers the Space.
    #[must_use]
    pub const fn administers(&self) -> bool {
        self.role.administers()
    }

    /// Returns whether this Account owns the Space.
    #[must_use]
    pub const fn owns(&self) -> bool {
        self.role.owns()
    }
}
