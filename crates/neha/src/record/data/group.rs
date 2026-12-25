//! Group authority event data and wire vocabulary.

use ts_rs::TS;

use serde::{Deserialize, Serialize};

use crate::id::Id;
use crate::record::EventDataError;

/// The largest Group Canvas this version accepts, in UTF-8 bytes.
pub const MAX_GROUP_CANVAS_BYTES: usize = 64 * 1024;

/// A User or Bot member of a Group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupMemberRef {
    /// A User member.
    User { id: Id },
    /// A Bot member.
    Bot { id: Id },
}

impl GroupMemberRef {
    /// Returns the member id whichever kind it names.
    #[must_use]
    pub const fn id(self) -> Id {
        match self {
            Self::User { id } | Self::Bot { id } => id,
        }
    }
}

/// The data of `neha.group.created`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupCreated {
    /// The Group identifier.
    pub group: Id,
    /// The User who owns the Group.
    pub owner: Id,
    /// The Group's name.
    pub name: String,
    /// A one-line description of what the Group is for; absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
}

impl GroupCreated {
    /// Checks the name and description a creation carries.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_group_name(&self.name)?;
        crate::record::validate_description(self.description.as_deref(), false)
    }
}

/// The data of `neha.group.updated`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupUpdated {
    /// The Group.
    pub group: Id,
    /// Its new name; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// Its new one-line description; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
    /// Whether the description goes back to none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_description: bool,
}

impl GroupUpdated {
    /// Checks the name and description an update sets or clears.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if let Some(name) = &self.name {
            validate_group_name(name)?;
        }
        crate::record::validate_description(self.description.as_deref(), self.clear_description)
    }
}

/// Checks the one authority on a Group name.
fn validate_group_name(name: &str) -> Result<(), EventDataError> {
    if name.is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
        return Err(EventDataError::Data(
            "a Group needs a bounded name without control characters".to_owned(),
        ));
    }
    Ok(())
}

/// The data of `neha.group.member_added`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupMemberAdded {
    /// The Group.
    pub group: Id,
    /// The User or Bot that joined.
    pub member: GroupMemberRef,
    /// The User who added the member.
    pub added_by: Id,
}

/// The data of `neha.group.member_removed`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupMemberRemoved {
    /// The Group.
    pub group: Id,
    /// The User or Bot that left.
    pub member: GroupMemberRef,
    /// The User who removed the member.
    pub removed_by: Id,
}

/// Who a Group's role applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupPrincipal {
    /// One User.
    User { id: Id },
    /// One Bot.
    Bot { id: Id },
    /// Every User in the Space, but no Bot.
    Everyone,
}

impl GroupPrincipal {
    /// Checks the role a principal can hold in a Group or Board.
    pub(super) fn validate_role(self, role: GroupRole) -> Result<(), EventDataError> {
        let allowed = match self {
            Self::User { .. } => true,
            Self::Bot { .. } => role == GroupRole::Post,
            Self::Everyone => role != GroupRole::Manage,
        };
        if !allowed {
            return Err(EventDataError::Data(
                "a Bot holds Post and everyone holds Read or Post".to_owned(),
            ));
        }
        Ok(())
    }

    /// Returns the Group member this principal names, when it names one.
    #[must_use]
    pub const fn as_member(self) -> Option<GroupMemberRef> {
        match self {
            Self::User { id } => Some(GroupMemberRef::User { id }),
            Self::Bot { id } => Some(GroupMemberRef::Bot { id }),
            Self::Everyone => None,
        }
    }
}

/// The part of a Group a principal may use.
///
/// The roles are ordered: `Manage` includes `Post`, and `Post` includes
/// `Read`. An owner holds `Manage` implicitly and the record never grants or
/// revokes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum GroupRole {
    /// Read the Group's record.
    Read,
    /// Read it and post in it.
    Post,
    /// Read, post, and manage its members, Bots, and Board.
    Manage,
}

impl GroupRole {
    /// Whether this role includes another.
    #[must_use]
    pub const fn includes(self, other: Self) -> bool {
        (self as u8) >= (other as u8)
    }
}

/// The data of `neha.group.grant_set`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupGrantSet {
    /// The Group.
    pub group: Id,
    /// The principal the role applies to.
    pub principal: GroupPrincipal,
    /// The role it holds.
    pub role: GroupRole,
}

impl GroupGrantSet {
    /// Checks the role the principal may hold.
    pub fn validate(&self) -> Result<(), EventDataError> {
        self.principal.validate_role(self.role)
    }
}

/// The data of `neha.group.grant_revoked`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupGrantRevoked {
    /// The Group.
    pub group: Id,
    /// The principal whose role is revoked.
    pub principal: GroupPrincipal,
}

impl GroupGrantRevoked {
    /// Checks the principal a revocation may name.
    pub fn validate(&self) -> Result<(), EventDataError> {
        Ok(())
    }
}

/// How a Bot answers new Messages in one Group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum GroupBotSubscription {
    /// It answers an address or a Reply that names it.
    #[default]
    Mentions,
    /// It also answers every new Thread.
    NewThreads,
}

/// The data of `neha.group.bot_subscription_set`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupBotSubscriptionSet {
    /// The Group.
    pub group: Id,
    /// The Bot whose subscription changed.
    pub bot: Id,
    /// How it answers new Messages.
    pub subscription: GroupBotSubscription,
}

/// The data of `neha.group.archived`.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupArchived {
    /// The Group.
    pub group: Id,
    /// True for archival and false for restoration.
    pub archived: bool,
}

/// The data of `neha.group.deleted`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupDeleted {
    /// The deleted Group.
    pub group: Id,
    /// The Group Owner who deleted it.
    pub deleted_by: Id,
    /// The User members who could read it before deletion.
    pub members: Vec<Id>,
    /// Whether everyone in the Space could read it before deletion.
    #[serde(default)]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub was_public: bool,
}

/// The data of `neha.group.board_set`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupBoardSet {
    /// The Group.
    pub group: Id,
    /// The Board it uses, or none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub board: Option<Id>,
}

/// The data of `neha.group.canvas_saved`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupCanvasSaved {
    /// The Group.
    pub group: Id,
    /// The revision this save writes; it starts at 1 and only grows.
    pub revision: u64,
    /// The whole Canvas, as Markdown; an empty string clears it.
    pub content: String,
}

impl GroupCanvasSaved {
    /// Checks the revision and the content bound.
    ///
    /// The projection still refuses a revision that is not the next one; this
    /// only keeps a save the record could never accept out of the record.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.revision == 0 {
            return Err(EventDataError::Data(
                "a Canvas revision starts at 1".to_owned(),
            ));
        }
        if self.content.len() > MAX_GROUP_CANVAS_BYTES {
            return Err(EventDataError::Data(format!(
                "a Canvas holds at most {MAX_GROUP_CANVAS_BYTES} bytes"
            )));
        }
        if self.content.contains('\0') {
            return Err(EventDataError::Data(
                "a Canvas cannot contain NUL".to_owned(),
            ));
        }

        Ok(())
    }
}

/// The data of the wire-only `neha.group.state_changed` projection.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupStateChanged {
    /// The Group whose aggregate state changed.
    pub group: Id,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventClass;
    use crate::record::EventKind;

    #[test]
    fn group_members_and_events_keep_their_wire_shape() {
        let user = Id::new();
        let bot = Id::new();
        let member = GroupMemberRef::Bot { id: bot };
        assert_eq!(
            serde_json::to_value(member).unwrap(),
            serde_json::json!({"kind": "bot", "id": bot})
        );
        assert_eq!(
            serde_json::from_value::<GroupMemberRef>(serde_json::json!({
                "kind": "user", "id": user
            }))
            .unwrap(),
            GroupMemberRef::User { id: user }
        );
        for kind in [
            EventKind::GroupCreated,
            EventKind::GroupMemberAdded,
            EventKind::GroupMemberRemoved,
        ] {
            assert_eq!(kind.class(), EventClass::Authority);
        }
    }

    #[test]
    fn a_canvas_save_is_bounded_and_round_trips() {
        let group = Id::new();
        let saved = GroupCanvasSaved {
            group,
            revision: 1,
            content: "## Goals\n\n- ship it".to_owned(),
        };
        assert!(saved.validate().is_ok());
        let value = serde_json::to_value(&saved).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "group": group,
                "revision": 1,
                "content": "## Goals\n\n- ship it",
            })
        );
        assert_eq!(
            serde_json::from_value::<GroupCanvasSaved>(value).unwrap(),
            saved
        );

        let mut invalid = saved.clone();
        invalid.revision = 0;
        assert!(invalid.validate().is_err(), "a revision starts at 1");
        let mut invalid = saved.clone();
        invalid.content = "x".repeat(MAX_GROUP_CANVAS_BYTES + 1);
        assert!(invalid.validate().is_err(), "the Canvas is bounded");
        let mut invalid = saved;
        invalid.content = "the plan\0hidden".to_owned();
        assert!(invalid.validate().is_err(), "the Canvas holds no NUL");
    }
}
