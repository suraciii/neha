//! Space-scoped member directory, invitation, and departure impact wire shapes.

use neha::id::Id;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Counts of a Member's Space-side resources that leaving or removal disposes.
///
/// The preview names no Bot, Page, Group, or Standing Work: the caller only
/// learns how much will change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct DepartureImpact {
    /// Bots the Member owns.
    pub owned_bots: usize,
    /// Owned Bots other Members may use.
    pub shared_bots: usize,
    /// Standing Work other Members created on those Bots.
    pub affected_other_standing_work: usize,
    /// Shared Pages that move to the Space Owner as read-only.
    pub shared_pages_to_archive: usize,
    /// Private Pages that will be deleted.
    pub private_pages_deleted: usize,
    /// Groups whose owner must choose an in-Group successor.
    pub groups_needing_successor: usize,
}

/// One Space Member projected through the existing Account-to-local-id mapping.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceDirectoryMember {
    /// The User id used by this Space's Record and commands.
    pub local_user_id: Id,
    /// The Control Plane Account id.
    pub account_id: Id,
    /// The Membership's display name.
    pub display_name: String,
    /// The Hosted sign-in email, when this Deployment requires one.
    pub email: Option<String>,
    /// The Local sign-in username, when this Deployment uses one.
    pub username: Option<String>,
    /// `owner`, `admin`, or `member`.
    pub role: String,
    /// When the Membership began, in Unix microseconds.
    pub joined_at: i64,
    /// Whether this Membership is the Space Owner.
    pub is_owner: bool,
    /// Whether the Account is a Deployment Operator.
    pub is_operator: bool,
    /// Whether the Account has a confirmed Authenticator.
    pub has_authenticator: bool,
}

/// The secret-free metadata of one Space invitation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceDirectoryInvitation {
    /// The invitation identifier.
    pub id: Id,
    /// When it was created, in Unix microseconds.
    pub created_at: i64,
    /// When it stops being valid, in Unix microseconds.
    pub expires_at: i64,
    /// `pending`, `used`, `expired`, `revoked`, or `declined`.
    pub status: String,
    /// The optional note naming its intended recipient.
    pub label: Option<String>,
    /// Maximum distinct Accounts this invitation admits (`0` = unlimited).
    pub max_uses: u32,
    /// How many Accounts have consumed this invitation so far.
    pub use_count: u32,
    /// `link` for a reusable link, `direct` for an invitation addressed to one Account.
    #[serde(default)]
    pub kind: String,
    /// The normalized email or username a direct invitation addresses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub recipient: Option<String>,
}

/// The one-time answer that creates a Space invitation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceDirectoryInvitationCreated {
    /// The root-origin invitation link, including its one-time fragment.
    /// Absent on an idempotent replay, which never reveals the secret again,
    /// and on a direct invitation, which has no shareable link.
    pub url: Option<String>,
    /// The invitation's secret-free metadata.
    pub invitation: SpaceDirectoryInvitation,
}

/// How many pending Space invitations address the signed-in Account.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ReceivedInvitationCount {
    /// Pending direct invitations addressed to this Account.
    pub pending_count: u32,
}
