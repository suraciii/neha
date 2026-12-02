//! How Users join a Space and who may administer it.
//!
//! The record names the User who acts, while the identity tables hold how
//! that User signs in. This family projects the roster, role changes, Space
//! ownership, settings, and Desktop quotas. Invitations deliberately project
//! nothing: their pending state belongs to the identity tables, and the
//! record event only tells Admin clients to refresh.

use neha::record::{
    Author, Event, SpaceQuotasUpdated, SpaceUpdated, UserJoined, UserTransferred, UserUpdated,
};

use super::{State, UserView};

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
