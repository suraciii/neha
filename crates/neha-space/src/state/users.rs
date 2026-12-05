//! How Users join a Space and who may administer it.
//!
//! The record names the User who acts, while the identity tables hold how
//! that User signs in. This family projects the roster, role changes, Space
//! ownership, settings, and Desktop quotas. Invitations deliberately project
//! nothing: their pending state belongs to the identity tables, and the
//! record event only tells Admin clients to refresh.

use neha::memory::MemoryScope;
use neha::record::{
    Author, Event, GroupMemberRef, GroupRole, PageAccess, SpaceQuotasUpdated, SpaceUpdated,
    UserJoined, UserRemoved, UserTransferred, UserUpdated,
};

use super::*;

/// Adds the User named by the event's author.
pub(super) fn apply_joined(
    state: &mut State,
    event: &Event,
    data: UserJoined,
) -> Result<(), String> {
    let Author::User(id) = event.author else {
        return Err("a joined User must author the event".to_owned());
    };
    let role = data.role();
    if state.users.contains_key(&id) {
        return Err("a User joined the record twice".to_owned());
    }
    if role.owns() && state.users.values().any(|user| user.role.owns()) {
        return Err("the record already has a Space Owner".to_owned());
    }
    let joined = UserView {
        id,
        display_name: data.display_name,
        role,
        authenticator: false,
    };
    state.users.insert(id, joined);
    state.user_order.push(id);
    Ok(())
}

/// Removes a User who left a hosted Space, transferring the resources whose
/// contract survives them. The event is written only after the trusted leave
/// orchestration has deleted the User's Bots, Vault entries, personal MCP
/// servers, and Standing Work and revoked or deleted their Computers.
pub(super) fn apply_removed(
    state: &mut State,
    event: &Event,
    data: UserRemoved,
) -> Result<(), String> {
    let Author::User(user) = event.author else {
        return Err("a removed User must author the event".to_owned());
    };
    if user != data.user || !state.users.contains_key(&user) {
        return Err("a removed User must exist and author the event".to_owned());
    }
    if state.users.get(&user).is_some_and(|view| view.role.owns()) {
        return Err("the Space Owner cannot leave".to_owned());
    }
    if !state
        .users
        .get(&data.owner)
        .is_some_and(|view| view.role.owns())
    {
        return Err("a removed User names the Space Owner".to_owned());
    }
    if state.bots.values().any(|bot| bot.owner == user) {
        return Err("a removed User still owns a Bot".to_owned());
    }
    if state.vault.iter().any(|entry| entry.owner == user) {
        return Err("a removed User still owns a Vault entry".to_owned());
    }
    if state
        .standing_work
        .values()
        .any(|work| work.creator == user)
    {
        return Err("a removed User still owns Standing Work".to_owned());
    }
    if state
        .mcps
        .iter()
        .any(|server| server.scope == neha::record::McpScope::User && server.user == Some(user))
    {
        return Err("a removed User still owns an MCP server".to_owned());
    }
    // The private memory of the User's own Chat goes with the User. The Group
    // notes the Bot wrote while acting for them stay with the Group's history.
    state
        .memories
        .retain(|entry| !(entry.scope == MemoryScope::User && entry.acting == user));

    // Private Pages disappear. Shared Pages become the Space Owner's read-only
    // archive and keep the audience they already had.
    let owned_pages = state
        .pages
        .iter()
        .filter_map(|(id, page)| {
            (page.view.owner == user).then_some((*id, page.view.access.clone()))
        })
        .collect::<Vec<_>>();
    for (id, access) in owned_pages {
        if access == PageAccess::OwnerOnly {
            state.pages.remove(&id);
        } else if let Some(page) = state.pages.get_mut(&id) {
            page.view.owner = data.owner;
            page.view.read_only = true;
            page.view.updated = event.at;
            page.view.seq = event.seq;
        }
    }

    // A Group Owner is succeeded by the earliest remaining User manager, or
    // the earliest remaining User. Bots cannot own Groups. With no User left,
    // the Group is deleted while its Messages stay in the record and projection.
    let groups = state.groups.keys().copied().collect::<Vec<_>>();
    for group in groups {
        let Some(view) = state.groups.get_mut(&group) else {
            continue;
        };
        view.members
            .retain(|member| member.member != GroupMemberRef::User { id: user });
        for work in state
            .standing_work
            .values_mut()
            .filter(|work| work.conversation == group && work.creator == user)
        {
            work.paused = true;
            work.next_due = None;
        }
        if view.owner == user {
            let successor = view
                .members
                .iter()
                .find_map(|member| match member.member {
                    GroupMemberRef::User { id } if member.role == GroupRole::Manage => Some(id),
                    _ => None,
                })
                .or_else(|| {
                    view.members.iter().find_map(|member| match member.member {
                        GroupMemberRef::User { id } => Some(id),
                        _ => None,
                    })
                });
            if let Some(successor) = successor {
                view.owner = successor;
                if let Some(member) = view
                    .members
                    .iter_mut()
                    .find(|member| member.member == GroupMemberRef::User { id: successor })
                {
                    member.role = GroupRole::Manage;
                }
            } else {
                state.groups.remove(&group);
                state.group_order.retain(|known| *known != group);
                state.group_threads.remove(&group);
            }
        }
    }

    // The leave orchestration already revoked Local credentials and deleted
    // Hosted Computers. Their durable rows leave the roster with the User.
    let computers = state
        .computers
        .iter()
        .filter_map(|(id, computer)| (computer.owner == user).then_some(*id))
        .collect::<std::collections::HashSet<_>>();
    state.computers.retain(|id, _| !computers.contains(id));
    state.computer_order.retain(|id| !computers.contains(id));

    // Private Chats cannot outlive their owner. Group history is deliberately
    // untouched, including Messages left by the departing User.
    let chats = state
        .chats
        .iter()
        .filter_map(|(id, chat)| (chat.owner == user).then_some(*id))
        .collect::<std::collections::HashSet<_>>();
    state.chats.retain(|id, _| !chats.contains(id));
    state
        .messages
        .retain(|message| !chats.contains(&message.chat));
    state.files.retain(|file| !chats.contains(&file.chat));
    let removed_runs = state
        .runs
        .iter()
        .filter_map(|(id, run)| (chats.contains(&run.chat)).then_some(*id))
        .collect::<std::collections::HashSet<_>>();
    state.runs.retain(|id, _| !removed_runs.contains(id));
    for run in removed_runs {
        state.run_usage.remove(&run);
    }
    for chat in chats {
        state.chat_runs.remove(&chat);
    }

    state.users.remove(&user);
    state.user_order.retain(|known| *known != user);
    state
        .notification_mutes
        .retain(|(owner, _), _| *owner != user);
    state.in_flight_modes.remove(&user);
    state.primary_bots.remove(&user);
    state
        .first_use_allowed
        .retain(|(_, owner, _)| *owner != user);
    state.script_runs.retain(|(_, owner, _, _)| *owner != user);
    state.mcp_calls.retain(|(_, owner, _, _)| *owner != user);
    Ok(())
}

/// Changes another User's role as the Space Owner.
pub(super) fn apply_updated(
    state: &mut State,
    event: &Event,
    data: UserUpdated,
) -> Result<(), String> {
    let Author::User(actor) = event.author else {
        return Err("a role change must be authored by a User".to_owned());
    };
    if !state
        .users
        .get(&actor)
        .is_some_and(|actor| actor.role.owns())
    {
        return Err("only the Space Owner changes a role".to_owned());
    }
    let Some(user) = state.users.get_mut(&data.user) else {
        return Err("no such User".to_owned());
    };
    if user.role == neha::role::Role::Owner {
        return Err("the Space Owner's role changes only by transfer".to_owned());
    }
    user.role = data.role;
    Ok(())
}

/// An invitation moved in the identity tables; the projection holds none.
pub(super) fn apply_invitation_changed() -> Result<(), String> {
    Ok(())
}

/// Changes a Space setting as the Space Owner or an Admin.
pub(super) fn apply_space_updated(
    state: &mut State,
    event: &Event,
    data: SpaceUpdated,
) -> Result<(), String> {
    let Author::User(actor) = event.author else {
        return Err("a Space setting must be authored by a User".to_owned());
    };
    if !state
        .users
        .get(&actor)
        .is_some_and(|user| user.role.administers())
    {
        return Err("only the Space Owner or an Admin changes the Space's settings".to_owned());
    }
    let was_paused = state.standing_work_paused;
    state.welcome_bot_setting = Some(data.welcome_bot);
    state.standing_work_paused = data.standing_work_paused;
    if was_paused && !data.standing_work_paused {
        let now = event.at;
        for work in state
            .standing_work
            .values_mut()
            .filter(|work| !work.paused && !work.done)
        {
            work.next_due = crate::standing::next_due(&work.trigger, now, &work.time_zone);
        }
    }
    Ok(())
}

/// Changes Desktop quotas as the Space Owner or an Admin.
pub(super) fn apply_space_quotas_updated(
    state: &mut State,
    event: &Event,
    data: SpaceQuotasUpdated,
) -> Result<(), String> {
    let Author::User(actor) = event.author else {
        return Err("Desktop quotas must be authored by a User".to_owned());
    };
    if !state
        .users
        .get(&actor)
        .is_some_and(|user| user.role.administers())
    {
        return Err("only the Space Owner or an Admin changes the Space's settings".to_owned());
    }
    state.desktop_quotas = Some((data.desktops_per_user, data.desktops_per_space));
    Ok(())
}

/// Transfers Space ownership from the acting Owner to another User.
pub(super) fn apply_transferred(
    state: &mut State,
    event: &Event,
    data: UserTransferred,
) -> Result<(), String> {
    let Author::User(owner) = event.author else {
        return Err("a transfer must be authored by a User".to_owned());
    };
    if !state.users.get(&owner).is_some_and(|user| user.role.owns()) {
        return Err("only the Space Owner transfers the Space".to_owned());
    }
    if data.to == owner {
        return Err("the Space cannot transfer to its Owner".to_owned());
    }
    if !state.users.contains_key(&data.to) {
        return Err("no such User".to_owned());
    }
    // The target becomes the Owner before the outgoing Owner becomes an
    // Admin, so the projection never holds no Owner.
    state
        .users
        .get_mut(&data.to)
        .expect("the target was just checked")
        .role = neha::role::Role::Owner;
    state
        .users
        .get_mut(&owner)
        .expect("the author was just checked")
        .role = neha::role::Role::Admin;
    Ok(())
}

impl State {
    /// Returns a Chat the User owns, whether or not its Bot still lets them
    /// use it. This is the read boundary for retained Chat history.
    #[must_use]
    pub fn owned_chat(&self, chat: Id, owner: Id) -> Option<&ChatView> {
        self.chats.get(&chat).filter(|chat| chat.owner == owner)
    }

    /// Returns a Chat the User may act in: its owner, while its Bot still lets
    /// them use it.
    ///
    /// Retained history reads through [`State::owned_chat`] instead. Removing a
    /// Bot's sharing closes this act boundary without deleting the Chat.
    #[must_use]
    pub fn reads_chat(&self, chat: Id, account: Id) -> Option<&ChatView> {
        self.chats
            .get(&chat)
            .filter(|chat| chat.owner == account && self.can_use_bot(chat.bot, account).is_some())
    }

    /// Returns how one User's Messages behave while a Run is in flight.
    #[must_use]
    pub fn in_flight_mode(&self, user: Id) -> neha::record::InFlightMode {
        self.in_flight_modes.get(&user).copied().unwrap_or_default()
    }

    /// Returns the Bot one User opens first.
    ///
    /// The User's pointer wins while it names a Bot they own. With no usable
    /// pointer, the first Bot they own in Bot id order is Primary, so a User who
    /// owns a Bot always has one and a shared Bot is never the fallback. Id
    /// order is UUID byte order, matching the client's canonical id text order.
    #[must_use]
    pub fn primary_bot(&self, user: Id) -> Option<Id> {
        self.primary_bots
            .get(&user)
            .copied()
            .filter(|bot| self.owned_bot(*bot, user).is_some())
            .or_else(|| {
                self.bots
                    .values()
                    .filter(|bot| bot.owner == user)
                    .map(|bot| bot.id)
                    .min()
            })
    }

    /// Returns whether the User's one initial Bot offer was recorded.
    #[must_use]
    pub fn primary_bot_initialized(&self, user: Id) -> bool {
        self.primary_bot_initialized.contains(&user)
    }
}
