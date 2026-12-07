//! How Computer events build the Machines a Bot can act through.
//!
//! The record names a Computer's owner, kind, Workspace, and sharing. The
//! live view overlays whether its channel is online and what its worker or
//! handshake can do; this family owns only the durable parts and the rules
//! that keep a Computer consistent with the Bots assigned to it.

use neha::record::{
    Author, ComputerCreated, ComputerDeleted, ComputerRenamed, ComputerSharing, ComputerUpdated,
};

use super::*;

/// Creates a Computer and its place in the roster.
pub(super) fn apply_created<S: StateAccess>(
    state: &mut S,
    data: ComputerCreated,
) -> Result<(), String> {
    let kind = data.kind.as_str().to_owned();
    let local = kind == "local";
    // A Hosted Computer always runs in the Space's own sandbox; only a real
    // machine's handshake can tell what it serves.
    let sandboxed = (kind == "hosted").then_some(true);
    // A record written before sharing was recorded has no sharing. Its Hosted
    // Computers held one Bot each, and its Local Computers could already hold
    // several.
    let sharing = data.sharing.unwrap_or(if kind == "hosted" {
        ComputerSharing::Exclusive
    } else {
        ComputerSharing::Shared
    });
    let name = if data.name.is_empty() || (data.default_computer && data.name == "Space Computer") {
        if data.default_computer {
            "Default Computer"
        } else {
            "Computer"
        }
        .to_owned()
    } else {
        data.name
    };
    state.insert_computer(
        data.computer,
        ComputerView {
            id: data.computer,
            owner: data.owner,
            kind,
            online: true,
            workspace: data.workspace,
            name,
            sharing,
            default_computer: data.default_computer,
            // The record does not know how this Space runs Hosted Computers;
            // the view overlays the capability.
            screen: false,
            supports_local_viewing: false,
            supports_local_control: false,
            screen_viewers: None,
            app_control: false,
            permissions: vec![],
            // The record does not know the worker's runtime phase either; the
            // view overlays it.
            asleep: false,
            starting: false,
            // A Local Computer declares what it serves at its handshake; a
            // Hosted Computer serves neither grants nor full access.
            supports_grants: local,
            supports_full_access: local,
            supports_cwd: local,
            path_style: Default::default(),
            sandboxed,
        },
    );
    state.push_computer_order(data.computer);
    Ok(())
}

/// Changes a Hosted Computer's sharing as its owner.
pub(super) fn apply_updated<S>(
    state: &mut S,
    event: &neha::record::Event,
    data: ComputerUpdated,
) -> Result<(), String>
where
    S: StateAccess,
{
    let computer = state
        .computer(&data.computer)
        .ok_or("an updated Computer must exist")?;
    if !matches!(event.author, Author::User(author) if author == computer.owner) {
        return Err("a Computer update comes from its owner".to_owned());
    }
    if computer.kind != "hosted" {
        return Err("only a Hosted Computer changes sharing".to_owned());
    }
    if computer.default_computer && data.sharing == ComputerSharing::Exclusive {
        return Err("the Default Computer stays shared".to_owned());
    }
    if data.sharing == ComputerSharing::Exclusive
        && state
            .bots()
            .filter(|bot| bot.computer == data.computer)
            .count()
            > 1
    {
        return Err("an exclusive Computer cannot hold more than one Bot".to_owned());
    }
    let computer = state
        .computer_mut(&data.computer)
        .ok_or("an updated Computer must exist")?;
    computer.sharing = data.sharing;
    Ok(())
}

/// Renames a Hosted Hosted Computer as its owner.
pub(super) fn apply_renamed<S>(
    state: &mut S,
    event: &neha::record::Event,
    data: ComputerRenamed,
) -> Result<(), String>
where
    S: StateAccess,
{
    let computer = state
        .computer(&data.computer)
        .ok_or("a renamed Hosted Computer must exist")?;
    if !matches!(event.author, Author::User(author) if author == computer.owner) {
        return Err("a Hosted Computer rename comes from its owner".to_owned());
    }
    if computer.kind != "hosted" {
        return Err("only a Hosted Computer is renamed".to_owned());
    }
    if computer.default_computer {
        return Err("the Default Computer cannot be renamed".to_owned());
    }
    let computer = state
        .computer_mut(&data.computer)
        .ok_or("a renamed Hosted Computer must exist")?;
    computer.name = data.name;
    Ok(())
}

/// Deletes a Computer only after its Bots have moved elsewhere.
pub(super) fn apply_deleted<S>(
    state: &mut S,
    event: &neha::record::Event,
    data: ComputerDeleted,
) -> Result<(), String>
where
    S: StateAccess,
{
    let computer = state
        .computer(&data.computer)
        .ok_or("a deleted Computer must exist")?;
    if !matches!(event.author, Author::User(author) if author == computer.owner) {
        return Err("a Computer deletion comes from its owner".to_owned());
    }
    if state.bots().any(|bot| bot.computer == data.computer) {
        return Err("a Computer with Bots cannot be deleted".to_owned());
    }
    state.remove_computer(&data.computer);
    state.retain_computer_order(|computer| *computer != data.computer);
    Ok(())
}

impl State {
    /// Returns the Space's Hosted Computer quotas, or the deployment defaults.
    #[must_use]
    pub fn hosted_computer_limits(&self, defaults: (u32, u32)) -> (u32, u32) {
        self.hosted_computer_quotas.unwrap_or(defaults)
    }
}
