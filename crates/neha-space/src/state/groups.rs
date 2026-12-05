//! Group authority and projection.
//!
//! A Group owns its Owner, Roster, per-Bot adder, and Grants. This module
//! rebuilds that authority from the record and answers the access questions the
//! rest of the Space asks about it.

use std::collections::HashMap;

use neha::id::Id;
use neha::memory::MemoryScope;
use neha::record::{
    Author, Event, GroupBotSubscription, GroupBotSubscriptionSet, GroupCreated, GroupDeleted,
    GroupGrantRevoked, GroupGrantSet, GroupMemberAdded, GroupMemberRef, GroupMemberRemoved,
    GroupPrincipal, GroupRole,
};

use super::{ChatStatus, GroupMemberView, GroupView, State};

impl State {
    /// Returns the role a User holds in a Group.
    ///
    /// An owner holds `Manage` implicitly. Everyone else holds the higher of
    /// their own Grant and the Group's `Everyone` Grant, so making a Group
    /// public can only widen access and no deny-list exists.
    #[must_use]
    pub fn group_role(&self, group: Id, account: Id) -> Option<GroupRole> {
        let view = self.groups.get(&group)?;
        if view.owner == account {
            return Some(GroupRole::Manage);
        }
        let explicit = view.members.iter().find_map(|member| match member.member {
            GroupMemberRef::User { id } if id == account => Some(member.role),
            _ => None,
        });
        match (explicit, view.everyone) {
            (Some(held), Some(everyone)) => Some(held.max(everyone)),
            (Some(held), None) => Some(held),
            (None, Some(everyone)) => Some(everyone),
            (None, None) => None,
        }
    }

    /// Returns the role a Bot holds in a Group.
    ///
    /// A Bot belongs to a Group only through its own Grant; `Everyone` never
    /// covers a Bot.
    #[must_use]
    pub fn bot_role(&self, group: Id, bot: Id) -> Option<GroupRole> {
        self.groups.get(&group).and_then(|view| {
            view.members.iter().find_map(|member| match member.member {
                GroupMemberRef::Bot { id } if id == bot => Some(member.role),
                _ => None,
            })
        })
    }

    /// Returns how a Bot answers new Messages in one Group.
    #[must_use]
    pub fn bot_subscription(&self, group: Id, bot: Id) -> Option<GroupBotSubscription> {
        self.groups.get(&group).and_then(|view| {
            view.members.iter().find_map(|member| match member.member {
                GroupMemberRef::Bot { id } if id == bot => member.subscription,
                _ => None,
            })
        })
    }

    /// Whether every User in the Space may read the Group.
    #[must_use]
    pub fn group_public(&self, group: Id) -> bool {
        self.groups.get(&group).is_some_and(GroupView::public)
    }

    /// Pauses the Standing Work one removed principal created or ran.
    fn pause_group_work(&mut self, group: Id, principal: GroupPrincipal) {
        for work in self.standing_work.values_mut().filter(|work| {
            work.conversation == group
                && match principal {
                    GroupPrincipal::User { id } => work.creator == id,
                    GroupPrincipal::Bot { id } => work.bot == id,
                    GroupPrincipal::Everyone => false,
                }
        }) {
            work.paused = true;
            work.next_due = None;
        }
    }

    /// Returns whether a User may read a Group.
    #[must_use]
    pub fn user_in_group(&self, group: Id, account: Id) -> bool {
        self.group_role(group, account)
            .is_some_and(|role| role.includes(GroupRole::Read))
    }

    /// Returns a Group the User may read.
    #[must_use]
    pub fn reads_group(&self, group: Id, account: Id) -> Option<&GroupView> {
        self.groups
            .get(&group)
            .filter(|_| self.user_in_group(group, account))
    }
}

/// Applies one `neha.group.created` event.
pub(super) fn apply_created(
    state: &mut State,
    event: &Event,
    data: GroupCreated,
) -> Result<(), String> {
    let Author::User(owner) = event.author else {
        return Err("a Group must be created by a User".to_owned());
    };
    if owner != data.owner || !state.users.contains_key(&owner) {
        return Err("a Group's creator is its Group Owner".to_owned());
    }
    if data.name.is_empty() || data.name.len() > 80 || data.name.chars().any(char::is_control) {
        return Err("a Group needs a bounded name without control characters".to_owned());
    }
    if state.groups.contains_key(&data.group) {
        return Err("a Group is created once".to_owned());
    }
    state.groups.insert(
        data.group,
        GroupView {
            id: data.group,
            owner,
            name: data.name,
            created: event.at,
            members: vec![GroupMemberView {
                member: GroupMemberRef::User { id: owner },
                added_by: None,
                role: GroupRole::Manage,
                subscription: None,
            }],
            everyone: None,
            status: ChatStatus::Idle,
            active_runs: Vec::new(),
            deleted_bots: Vec::new(),
            board_id: None,
        },
    );
    state.group_threads.insert(data.group, HashMap::new());
    state.group_order.push(data.group);
    Ok(())
}

/// Applies one historical `neha.group.member_added` event.
pub(super) fn apply_member_added(
    state: &mut State,
    event: &Event,
    data: GroupMemberAdded,
) -> Result<(), String> {
    let Author::User(adder) = event.author else {
        return Err("a Group member is added by a User".to_owned());
    };
    if data.added_by != adder {
        return Err("a Group member's adder is its author".to_owned());
    }
    let group = state
        .groups
        .get(&data.group)
        .cloned()
        .ok_or("a Group member joins an existing Group")?;
    if !state.users.contains_key(&adder) {
        return Err("a Group member's adder must exist".to_owned());
    }
    if group
        .members
        .iter()
        .any(|member| member.member == data.member)
    {
        return Err("a Group member is added once".to_owned());
    }
    let added_by = match data.member {
        GroupMemberRef::User { id } => {
            if adder != group.owner {
                return Err("only the Group Owner adds a User".to_owned());
            }
            if !state.users.contains_key(&id) {
                return Err("a Group User must exist".to_owned());
            }
            None
        }
        GroupMemberRef::Bot { id } => {
            state.bots.get(&id).ok_or("a Group Bot must exist")?;
            if group
                .members
                .iter()
                .filter(|member| matches!(member.member, GroupMemberRef::Bot { .. }))
                .count()
                >= 10
            {
                return Err("a Group holds at most ten Bots".to_owned());
            }
            Some(adder)
        }
    };
    let subscription = match data.member {
        GroupMemberRef::Bot { .. } => Some(GroupBotSubscription::Mentions),
        GroupMemberRef::User { .. } => None,
    };
    if let Some(group) = state.groups.get_mut(&data.group) {
        group.members.push(GroupMemberView {
            member: data.member,
            added_by,
            role: GroupRole::Post,
            subscription,
        });
    }
    Ok(())
}

/// Applies one historical `neha.group.member_removed` event.
pub(super) fn apply_member_removed(
    state: &mut State,
    event: &Event,
    data: GroupMemberRemoved,
) -> Result<(), String> {
    let Author::User(remover) = event.author else {
        return Err("a Group member is removed by a User".to_owned());
    };
    if data.removed_by != remover {
        return Err("a Group member's remover is its author".to_owned());
    }
    let group = state
        .groups
        .get(&data.group)
        .cloned()
        .ok_or("a Group member leaves an existing Group")?;
    let removed = group
        .members
        .iter()
        .find(|member| member.member == data.member)
        .cloned()
        .ok_or("a removed member must belong to the Group")?;
    let keeps_post = match data.member {
        GroupMemberRef::User { .. } => group
            .everyone
            .is_some_and(|role| role.includes(GroupRole::Post)),
        GroupMemberRef::Bot { .. } => false,
    };
    match data.member {
        GroupMemberRef::User { id } => {
            if id == group.owner || (remover != group.owner && remover != id) {
                return Err("only the Group Owner or the User removes a User member".to_owned());
            }
        }
        GroupMemberRef::Bot { id } => {
            let bot = state.bots.get(&id).ok_or("a Group Bot must exist")?;
            if remover != group.owner && removed.added_by != Some(remover) && bot.owner != remover {
                return Err("this User cannot remove the Group Bot".to_owned());
            }
        }
    }
    if let Some(group) = state.groups.get_mut(&data.group) {
        group.members.retain(|member| member.member != data.member);
    }
    if !keeps_post {
        for work in state.standing_work.values_mut().filter(|work| {
            work.conversation == data.group
                && match data.member {
                    GroupMemberRef::User { id } => work.creator == id,
                    GroupMemberRef::Bot { id } => work.bot == id,
                }
        }) {
            work.paused = true;
            work.next_due = None;
        }
    }
    Ok(())
}

/// Applies one `neha.group.grant_set` event.
pub(super) fn apply_grant_set(
    state: &mut State,
    event: &Event,
    data: GroupGrantSet,
) -> Result<(), String> {
    let Author::User(actor) = event.author else {
        return Err("a Group role is set by a User".to_owned());
    };
    if !state.users.contains_key(&actor) {
        return Err("a Group role's author must exist".to_owned());
    }
    let group = state
        .groups
        .get(&data.group)
        .cloned()
        .ok_or("a Group role belongs to an existing Group")?;
    if !state
        .group_role(data.group, actor)
        .is_some_and(|role| role.includes(GroupRole::Manage))
    {
        return Err("only a Group manager sets a role".to_owned());
    }
    match data.principal {
        GroupPrincipal::Everyone => {
            state
                .groups
                .get_mut(&data.group)
                .expect("the Group was read above")
                .everyone = Some(data.role);
        }
        GroupPrincipal::User { id } => {
            if id == group.owner {
                return Err("the Group Owner's role is implicit".to_owned());
            }
            if !state.users.contains_key(&id) {
                return Err("a Group User must exist".to_owned());
            }
            if let Some(member) = state.groups.get_mut(&data.group).and_then(|group| {
                group.members.iter_mut().find(|member| {
                        matches!(member.member, GroupMemberRef::User { id: held } if held == id)
                    })
            }) {
                member.role = data.role;
            } else if let Some(group) = state.groups.get_mut(&data.group) {
                group.members.push(GroupMemberView {
                    member: GroupMemberRef::User { id },
                    added_by: Some(actor),
                    role: data.role,
                    subscription: None,
                });
            }
        }
        GroupPrincipal::Bot { id } => {
            if !state.bots.contains_key(&id) {
                return Err("a Group Bot must exist".to_owned());
            }
            if state.can_use_bot(id, actor).is_none() {
                return Err("a Group Bot needs its adder's Bot Access".to_owned());
            }
            if let Some(member) = state.groups.get_mut(&data.group).and_then(|group| {
                group.members.iter_mut().find(|member| {
                        matches!(member.member, GroupMemberRef::Bot { id: held } if held == id)
                    })
            }) {
                member.role = data.role;
            } else if let Some(group) = state.groups.get_mut(&data.group) {
                if group
                    .members
                    .iter()
                    .filter(|member| matches!(member.member, GroupMemberRef::Bot { .. }))
                    .count()
                    >= 10
                {
                    return Err("a Group holds at most ten Bots".to_owned());
                }
                group.members.push(GroupMemberView {
                    member: GroupMemberRef::Bot { id },
                    added_by: Some(actor),
                    role: data.role,
                    subscription: Some(GroupBotSubscription::Mentions),
                });
            }
        }
    }
    Ok(())
}

/// Applies one `neha.group.grant_revoked` event.
pub(super) fn apply_grant_revoked(
    state: &mut State,
    event: &Event,
    data: GroupGrantRevoked,
) -> Result<(), String> {
    let Author::User(actor) = event.author else {
        return Err("a Group role is revoked by a User".to_owned());
    };
    if !state.users.contains_key(&actor) {
        return Err("a Group role's author must exist".to_owned());
    }
    let group = state
        .groups
        .get(&data.group)
        .cloned()
        .ok_or("a Group role belongs to an existing Group")?;
    match data.principal {
        GroupPrincipal::Everyone => {
            if !state
                .group_role(data.group, actor)
                .is_some_and(|role| role.includes(GroupRole::Manage))
            {
                return Err("only a Group manager revokes a role".to_owned());
            }
            if group.everyone.is_none() {
                return Err("everyone holds no role in the Group".to_owned());
            }
            state
                .groups
                .get_mut(&data.group)
                .expect("the Group was read above")
                .everyone = None;
        }
        GroupPrincipal::User { id } => {
            if id == group.owner {
                return Err("the Group Owner's role is implicit".to_owned());
            }
            if actor == id && group.public() {
                return Err("a public Group has no leave".to_owned());
            }
            if actor != id
                && !state
                    .group_role(data.group, actor)
                    .is_some_and(|role| role.includes(GroupRole::Manage))
            {
                return Err("only the User or a Group manager revokes a role".to_owned());
            }
            if !group.members.iter().any(
                |member| matches!(member.member, GroupMemberRef::User { id: held } if held == id),
            ) {
                return Err("a revoked User holds no role".to_owned());
            }
            let keeps_post = group
                .everyone
                .is_some_and(|role| role.includes(GroupRole::Post));
            if let Some(group) = state.groups.get_mut(&data.group) {
                group.members.retain(|member| {
                    !matches!(member.member, GroupMemberRef::User { id: held } if held == id)
                });
            }
            if !keeps_post {
                state.pause_group_work(data.group, data.principal);
            }
        }
        GroupPrincipal::Bot { id } => {
            let removed = group
                .members
                .iter()
                .find(|member| {
                    matches!(member.member, GroupMemberRef::Bot { id: held } if held == id)
                })
                .cloned()
                .ok_or("a revoked Bot holds no role")?;
            let bot = state.bots.get(&id).ok_or("a Group Bot must exist")?;
            if actor != bot.owner
                && removed.added_by != Some(actor)
                && !state
                    .group_role(data.group, actor)
                    .is_some_and(|role| role.includes(GroupRole::Manage))
            {
                return Err("this User cannot revoke the Group Bot".to_owned());
            }
            if let Some(group) = state.groups.get_mut(&data.group) {
                group.members.retain(|member| {
                    !matches!(member.member, GroupMemberRef::Bot { id: held } if held == id)
                });
            }
            state.pause_group_work(data.group, data.principal);
        }
    }
    Ok(())
}

/// Applies one `neha.group.bot_subscription_set` event.
pub(super) fn apply_subscription_set(
    state: &mut State,
    event: &Event,
    data: GroupBotSubscriptionSet,
) -> Result<(), String> {
    let Author::User(actor) = event.author else {
        return Err("a Group subscription is set by a User".to_owned());
    };
    if !state.users.contains_key(&actor) {
        return Err("a Group subscription's author must exist".to_owned());
    }
    if !state
        .group_role(data.group, actor)
        .is_some_and(|role| role.includes(GroupRole::Manage))
    {
        return Err("only a Group manager sets a subscription".to_owned());
    }
    let member = state
        .groups
        .get_mut(&data.group)
        .and_then(|group| {
            group.members.iter_mut().find(
                |member| matches!(member.member, GroupMemberRef::Bot { id } if id == data.bot),
            )
        })
        .ok_or("a subscription names a Group Bot")?;
    member.subscription = Some(data.subscription);
    Ok(())
}

/// Applies one `neha.group.deleted` event.
pub(super) fn apply_deleted(
    state: &mut State,
    event: &Event,
    data: GroupDeleted,
) -> Result<(), String> {
    let Author::User(deleter) = event.author else {
        return Err("a Group is deleted by a User".to_owned());
    };
    let group = state
        .groups
        .get(&data.group)
        .ok_or("a deleted Group must exist")?;
    if deleter != group.owner || data.deleted_by != deleter {
        return Err("only the Group Owner deletes a Group".to_owned());
    }
    let mut members = group
        .members
        .iter()
        .filter_map(|member| match member.member {
            GroupMemberRef::User { id } => Some(id),
            GroupMemberRef::Bot { .. } => None,
        })
        .collect::<Vec<_>>();
    members.sort_unstable();
    if members != data.members {
        return Err("a deleted Group names its former User members".to_owned());
    }
    if group.public() != data.was_public {
        return Err("a deleted Group states whether it was public".to_owned());
    }
    state.groups.remove(&data.group);
    state.group_order.retain(|known| *known != data.group);
    state.group_threads.remove(&data.group);
    // The Group's memory lives with the Group; its Messages stay in the
    // record, but no entry may point at a Group the projection no longer has.
    state
        .memories
        .retain(|entry| !(entry.scope == MemoryScope::Group && entry.scope_id == Some(data.group)));
    for work in state
        .standing_work
        .values_mut()
        .filter(|work| work.conversation == data.group)
    {
        work.paused = true;
        work.next_due = None;
    }
    Ok(())
}
