//! How Users join a Space and who may administer it.
//!
//! The record names the User who acts, while the identity tables hold how
//! that User signs in. This family projects the roster, role changes, Space
//! ownership, settings, and Desktop quotas. Invitations deliberately project
//! nothing: their pending state belongs to the identity tables, and the
//! record event only tells Admin clients to refresh.

use neha::record::{
    Author, Event, GroupMemberRef, GroupRole, SpaceLimitsUpdated, SpaceQuotasUpdated,
    SpaceReviewModel, SpaceUpdated, UserJoined, UserRemoved, UserTransferred, UserUpdated,
};

use super::RunScope;

use super::*;

/// Adds the User named by the event's author.
pub(super) fn apply_joined<S>(state: &mut S, event: &Event, data: UserJoined) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(id) = event.author else {
        return Err("a joined User must author the event".to_owned());
    };
    let role = data.role();
    if state.user(&id).is_some() {
        return Err("a User joined the record twice".to_owned());
    }
    if role.owns() && state.users().any(|user| user.role.owns()) {
        return Err("the record already has a Space Owner".to_owned());
    }
    let joined = UserView {
        id,
        display_name: data.display_name,
        role,
        authenticator: false,
    };
    state.insert_user(id, joined);
    state.push_user_order(id);
    state.set_roster_seq(Some(event.seq));
    Ok(())
}

/// Removes a User who left a hosted Space, transferring the resources whose
/// contract survives them. The event is written only after the trusted leave
/// orchestration has deleted the User's Bots, Vault entries, personal MCP
/// servers, and Automation and revoked or deleted their Computers.
pub(super) fn apply_removed<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: UserRemoved,
) -> Result<(), String>
where
    S: StateAccess,
    C: super::ColdAccess,
{
    let Author::User(user) = event.author else {
        return Err("a removed User must author the event".to_owned());
    };
    if user != data.user || state.user(&user).is_none() {
        return Err("a removed User must exist and author the event".to_owned());
    }
    if state.user(&user).is_some_and(|view| view.role.owns()) {
        return Err("the Space Owner cannot leave".to_owned());
    }
    if !state.user(&data.owner).is_some_and(|view| view.role.owns()) {
        return Err("a removed User names the Space Owner".to_owned());
    }
    if state.bots().any(|bot| bot.owner == user) {
        return Err("a removed User still owns a Bot".to_owned());
    }
    if state.vault().any(|entry| entry.owner == user) {
        return Err("a removed User still owns a Vault entry".to_owned());
    }
    if state.automation().any(|work| work.creator == user) {
        return Err("a removed User still owns Automation".to_owned());
    }
    if state
        .mcps()
        .any(|server| server.scope == neha::record::McpScope::User && server.user == Some(user))
    {
        return Err("a removed User still owns an MCP server".to_owned());
    }
    cold.retire_memory_tombstones(MemoryTombstoneRetire::User(data.user));
    // Identify strictly private solo Standalone Boards owned by the departing
    // User before syncing Pages: Pages belonging to a solo Board disappear with
    // it instead of transferring private content to the Space Owner.
    let solo_boards: std::collections::HashSet<Id> = state
        .board_entries()
        .filter(|(_, board)| board.standalone && board.owner == user && !board.grants().is_shared())
        .map(|(board, _)| *board)
        .collect();
    // The ACL index names the departing User's Pages without reading Page
    // bodies: private ones disappear and shared ones become the Space Owner's
    // read-only archive.
    super::pages::sync_removed_user_page_acls(
        state,
        cold,
        event,
        data.user,
        data.owner,
        &solo_boards,
    )?;

    // A Group Owner is succeeded by the earliest remaining User manager, or
    // the earliest remaining User. Bots cannot own Groups. With no User left,
    // the Group is deleted while its Messages stay in the record and projection.
    let groups = state
        .groups_entries()
        .map(|(id, _)| *id)
        .collect::<Vec<_>>();
    for group in groups {
        state.update_automation_where(
            |_, work| work.conversation == group && work.creator == user,
            |_, work| {
                work.paused = true;
                work.next_due = None;
            },
        );
        let Some(view) = state.group_mut(&group) else {
            continue;
        };
        view.members
            .retain(|member| member.member != GroupMemberRef::User { id: user });
        let remove_group = if view.owner == user {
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
                false
            } else {
                true
            }
        } else {
            false
        };
        if remove_group {
            state.remove_group(&group);
            state.retain_group_order(|known| *known != group);
            cold.remove_group_threads(group);
            cold.retire_memory_tombstones(MemoryTombstoneRetire::Group(group));
            state.remove_chat_runs(&group);
            state.retain_notification_mutes(|(_, scope), _| {
                *scope != neha::record::NotificationScope::Group { group }
            });
        }
    }

    // A standalone Board keeps its own Grants. The departing User loses every
    // Grant. Strictly private solo Boards owned by the departing User (no
    // other User Grant and `everyone == None`) are deleted, mirroring solo
    // Groups above. Shared Boards owned by the departing User transfer to the
    // earliest remaining User manager, then the earliest remaining User, and
    // finally the Space Owner (for public Boards with no explicit User left).
    let boards = state
        .board_entries()
        .filter(|(_, board)| board.standalone)
        .map(|(board, _)| *board)
        .collect::<Vec<_>>();
    for board in boards {
        if solo_boards.contains(&board) {
            state.remove_board(&board);
            cold.remove_group_threads(board);
            cold.retire_memory_tombstones(MemoryTombstoneRetire::Board(board));
            state.remove_chat_runs(&board);
            cold.retain_tasks(|_, task| task.group != board);
            cold.retain_vault_requests(|_, request| request.chat != board);
            state.retain_notification_mutes(|(_, scope), _| {
                *scope != (neha::record::NotificationScope::Board { board })
            });
            state.update_groups_where(
                |_, group| group.board_id == Some(board),
                |_, group| group.board_id = None,
            );
            continue;
        }
        let Some(view) = state.board_mut(&board) else {
            continue;
        };
        view.members
            .retain(|grant| grant.member != GroupMemberRef::User { id: user });
        if view.owner != user {
            continue;
        }
        let successor = view
            .members
            .iter()
            .find_map(|grant| match grant.member {
                GroupMemberRef::User { id } if grant.role == GroupRole::Manage => Some(id),
                _ => None,
            })
            .or_else(|| {
                view.members.iter().find_map(|grant| match grant.member {
                    GroupMemberRef::User { id } => Some(id),
                    _ => None,
                })
            })
            .unwrap_or(data.owner);
        view.owner = successor;
        if let Some(grant) = view
            .members
            .iter_mut()
            .find(|grant| grant.member == GroupMemberRef::User { id: successor })
        {
            grant.role = GroupRole::Manage;
        } else {
            view.members.push(GroupMemberView {
                member: GroupMemberRef::User { id: successor },
                added_by: None,
                role: GroupRole::Manage,
                subscription: None,
            });
        }
    }

    // The leave orchestration already revoked Local credentials and deleted
    // Hosted Computers. Their durable rows leave the roster with the User.
    let computers = state
        .computers_entries()
        .filter_map(|(id, computer)| (computer.owner == user).then_some(*id))
        .collect::<std::collections::HashSet<_>>();
    state.retain_computers(|id, _| !computers.contains(id));
    state.retain_computer_order(|id| !computers.contains(id));
    if !computers.is_empty() {
        state.retain_computer_grants(|(computer, _)| !computers.contains(computer));
        state.retain_screen_generations(|(computer, _), _| !computers.contains(computer));
    }

    // Private Chats cannot outlive their owner. Group history is deliberately
    // untouched, including Messages left by the departing User.
    let chats = state
        .chats_entries()
        .filter_map(|(id, chat)| (chat.owner == user).then_some(*id))
        .collect::<std::collections::HashSet<_>>();
    state.retain_chats(|id, _| !chats.contains(id));
    cold.remove_messages_in_chats(&chats, event.seq);
    cold.remove_files_in_chats(&chats, event.seq);
    let mut scope_chats = chats.iter().copied().collect::<Vec<_>>();
    scope_chats.sort_unstable();
    let cold_read_runs = match cold.cascaded_run_ids() {
        Some(cold_read) => Some(
            cold_read
                .get(&RunScope::Chats(scope_chats))
                .ok_or("the cold read omitted the Run scope of a User removal")?
                .clone(),
        ),
        None => None,
    };
    let typed_runs = cold_read_runs.is_some();
    let removed_runs = match cold_read_runs {
        Some(runs) => runs,
        None => state
            .runs_entries()
            .filter_map(|(id, run)| chats.contains(&run.chat).then_some(*id))
            .collect::<std::collections::BTreeSet<_>>(),
    };
    let mut discarded_runs = removed_runs;
    // Runs that finished earlier in this same batch already left Hot state for
    // the cold terminal set; their pending steer writes go with the deletion.
    discarded_runs.extend(
        cold.terminal_runs()
            .filter(|run| chats.contains(&run.chat))
            .map(|run| run.id),
    );
    if typed_runs {
        let same_batch = state
            .runs_entries()
            .filter(|(_, run)| chats.contains(&run.chat))
            .map(|(run, _)| *run)
            .collect::<Vec<_>>();
        discarded_runs.extend(same_batch);
        state.discard_runs(&discarded_runs);
    } else {
        state.clear_discarded_run_state(&discarded_runs);
        state.retain_runs(|id, _| !discarded_runs.contains(id));
    }
    cold.retire_run_steers(&discarded_runs);
    cold.retain_terminal_runs(|_, run| !chats.contains(&run.chat));
    for chat in chats {
        state.remove_chat_runs(&chat);
    }

    // Named access survives in other Members' Bots unless the departure
    // explicitly removes it. Update only the Bots that name this User so an
    // unrelated Bot is not touched by the replay.
    state.update_bots_where(
        |_, bot| bot.access.named().contains(&user),
        |_, bot| {
            bot.access = bot.access.clone().normalized(|known| known != user);
        },
    );
    state.remove_user(&user);
    state.mcps_update_where(
        |server| server.user_oauth_clients.contains_key(&user),
        |server| {
            server.user_oauth_clients.remove(&user);
        },
    );
    state.retain_user_order(|known| *known != user);
    state.retain_notification_mutes(|(owner, _), _| *owner != user);
    state.retain_approval_exceptions(|(owner, _), _| *owner != user);
    state.retain_labs_overrides(|(scope, owner, _), _| {
        !(*scope == neha::flags::LabsScope::User && *owner == Some(user))
    });
    state.remove_in_flight_mode(&user);
    state.remove_approval_mode(&user);
    state.remove_primary_bot(&user);
    state.remove_primary_bot_initialized(&user);
    state.retain_first_use_allowed(|(_, owner, computer)| {
        *owner != user && !computers.contains(computer)
    });
    state.retain_owner_computer_allowed(|(owner, computer)| {
        *owner != user && !computers.contains(computer)
    });
    state.retain_script_runs(|(_, owner, _, _)| *owner != user);
    state.set_roster_seq(Some(event.seq));
    Ok(())
}

/// Changes another User's role as the Space Owner.
pub(super) fn apply_updated<S>(
    state: &mut S,
    event: &Event,
    data: UserUpdated,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(actor) = event.author else {
        return Err("a role change must be authored by a User".to_owned());
    };
    if !state.user(&actor).is_some_and(|actor| actor.role.owns()) {
        return Err("only the Space Owner changes a role".to_owned());
    }
    let Some(user) = state.user_mut(&data.user) else {
        return Err("no such User".to_owned());
    };
    if user.role == neha::role::Role::Owner {
        return Err("the Space Owner's role changes only by transfer".to_owned());
    }
    user.role = data.role;
    state.set_roster_seq(Some(event.seq));
    Ok(())
}

/// An invitation moved in the identity tables; the projection holds none.
pub(super) fn apply_invitation_changed() -> Result<(), String> {
    Ok(())
}

/// Changes a Space setting as the Space Owner or an Admin.
pub(super) fn apply_space_updated<S>(
    state: &mut S,
    event: &Event,
    data: SpaceUpdated,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(actor) = event.author else {
        return Err("a Space setting must be authored by a User".to_owned());
    };
    if !state
        .user(&actor)
        .is_some_and(|user| user.role.administers())
    {
        return Err("only the Space Owner or an Admin changes the Space's settings".to_owned());
    }
    let was_paused = state.automations_paused();
    state.set_welcome_bot_setting(Some(data.welcome_bot));
    state.set_automations_paused(data.automations_paused);
    if let Some(allow) = data.allow_personal_providers {
        state.set_allow_personal_providers_setting(Some(allow));
    }
    if let Some(web_search) = data.web_search {
        web_search
            .validate(false)
            .map_err(|reason| format!("invalid web search configuration: {reason}"))?;
        state.set_space_web_search(Some(web_search));
    }
    if was_paused && !data.automations_paused {
        let now = event.at;
        state.update_automation_where(
            |_, work| !work.paused && !work.done,
            |_, work| {
                work.next_due =
                    crate::state::schedule::next_due(&work.trigger, now, &work.time_zone);
            },
        );
    }
    Ok(())
}

/// Changes Desktop quotas as the Space Owner or an Admin.
pub(super) fn apply_space_quotas_updated<S>(
    state: &mut S,
    event: &Event,
    data: SpaceQuotasUpdated,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(actor) = event.author else {
        return Err("Desktop quotas must be authored by a User".to_owned());
    };
    if !state
        .user(&actor)
        .is_some_and(|user| user.role.administers())
    {
        return Err("only the Space Owner or an Admin changes the Space's settings".to_owned());
    }
    state.set_desktop_quotas(Some((
        data.hosted_computers_per_user,
        data.hosted_computers_per_space,
    )));
    Ok(())
}

/// Changes the Space's concurrency limits as the Space Owner or an Admin.
pub(super) fn apply_space_limits_updated<S>(
    state: &mut S,
    event: &Event,
    data: SpaceLimitsUpdated,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(actor) = event.author else {
        return Err("concurrency limits must be authored by a User".to_owned());
    };
    if !state
        .user(&actor)
        .is_some_and(|user| user.role.administers())
    {
        return Err("only the Space Owner or an Admin changes the Space's settings".to_owned());
    }
    data.validate()
        .map_err(|error| format!("invalid concurrency limits: {error}"))?;
    state.set_space_limits(if data.is_empty() {
        None
    } else {
        Some(data.to_override())
    });
    Ok(())
}

/// Chooses the Model Auto review calls as the Space Owner or an Admin.
///
/// The record keeps the id without checking that the Model still resolves: a
/// later Provider removal must not make an already committed choice stop the
/// record from replaying. Auto review skips an id that no longer resolves.
pub(super) fn apply_space_review_model<S>(
    state: &mut S,
    event: &Event,
    data: SpaceReviewModel,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(actor) = event.author else {
        return Err("a review Model must be chosen by a User".to_owned());
    };
    if !state
        .user(&actor)
        .is_some_and(|user| user.role.administers())
    {
        return Err("only the Space Owner or an Admin chooses the Space's review Model".to_owned());
    }
    state.set_review_model(data.model);
    Ok(())
}

/// Transfers Space ownership from the acting Owner to another User.
pub(super) fn apply_transferred<S>(
    state: &mut S,
    event: &Event,
    data: UserTransferred,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(owner) = event.author else {
        return Err("a transfer must be authored by a User".to_owned());
    };
    if !state.user(&owner).is_some_and(|user| user.role.owns()) {
        return Err("only the Space Owner transfers the Space".to_owned());
    }
    if data.to == owner {
        return Err("the Space cannot transfer to its Owner".to_owned());
    }
    if state.user(&data.to).is_none() {
        return Err("no such User".to_owned());
    }
    // The target becomes the Owner before the outgoing Owner becomes an
    // Admin, so the projection never holds no Owner.
    state
        .user_mut(&data.to)
        .expect("the target was just checked")
        .role = neha::role::Role::Owner;
    state
        .user_mut(&owner)
        .expect("the author was just checked")
        .role = neha::role::Role::Admin;
    state.set_roster_seq(Some(event.seq));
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

    /// Returns how often one User's Bots ask before acting.
    #[must_use]
    pub fn approval_mode(&self, user: Id) -> neha::record::ApprovalMode {
        self.approval_modes.get(&user).copied().unwrap_or_default()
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
