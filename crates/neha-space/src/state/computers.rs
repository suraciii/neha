//! How Computer events build the Machines a Bot can act through.
//!
//! The record names a Computer's owner, kind, Workspace, and sharing. The
//! live view overlays whether its channel is online and what its worker or
//! handshake can do; this family owns only the durable parts and the rules
//! that keep a Computer consistent with the Bots assigned to it.

use neha::record::{
    Author, ComputerCreated, ComputerDeleted, ComputerGrantAdded, ComputerGrantRemoved,
    ComputerRenamed, ComputerSharing, ComputerUpdated, Event,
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
    let name = if data.name.is_empty() {
        if data.space {
            "Space Computer"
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
            space: data.space,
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
            awake_since: None,
            draining_reason: None,
            // A Local Computer declares what it serves at its handshake; a
            // Hosted Computer serves neither grants nor full access.
            supports_grants: local,
            supports_full_access: local,
            supports_cwd: local,
            path_style: Default::default(),
            sandboxed,
            home_bots: Vec::new(),
            granted_bots: Vec::new(),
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
    if computer.space && data.sharing == ComputerSharing::Exclusive {
        return Err("the Space Computer stays shared".to_owned());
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

/// Renames a Hosted Desktop as its owner.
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
        .ok_or("a renamed Desktop must exist")?;
    if !matches!(event.author, Author::User(author) if author == computer.owner) {
        return Err("a Desktop rename comes from its owner".to_owned());
    }
    if computer.kind != "hosted" {
        return Err("only a Hosted Computer is renamed".to_owned());
    }
    if computer.space {
        return Err("the Space Computer cannot be renamed".to_owned());
    }
    let computer = state
        .computer_mut(&data.computer)
        .ok_or("a renamed Desktop must exist")?;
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
    state.retain_computer_grants(|(computer, _)| *computer != data.computer);
    Ok(())
}

/// Records that a Computer's owner lets one of their Bots use it.
pub(super) fn apply_grant_added<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: ComputerGrantAdded,
) -> Result<(), String> {
    let computer = state
        .computer(&data.computer)
        .ok_or("a Computer grant names an existing Computer")?;
    let bot = state
        .bot(&data.bot)
        .ok_or("a Computer grant names an existing Bot")?;
    if !matches!(event.author, Author::User(author)
        if author == computer.owner && author == bot.owner)
    {
        return Err("a Computer grant comes from the owner of both".to_owned());
    }
    if bot.computer == data.computer {
        return Err("a Bot's Home Computer needs no grant".to_owned());
    }
    if computer.kind != "local" {
        return Err("only a Local Computer can be granted to a Bot in this version".to_owned());
    }
    if state.contains_computer_grant(&(data.computer, data.bot)) {
        return Ok(());
    }
    // A grant makes the Bot a user of the Computer, so an exclusive Computer
    // may hold only one Bot across its Home Bots and its granted Bots.
    if computer.sharing == ComputerSharing::Exclusive {
        let already_used = state.bots().any(|other| other.computer == data.computer)
            || state
                .computer_grants_iter()
                .any(|(granted, _)| *granted == data.computer);
        if already_used {
            return Err(
                "an exclusive Computer cannot be used by more than one Bot; set it to shared first"
                    .to_owned(),
            );
        }
    }
    state.insert_computer_grant((data.computer, data.bot));
    Ok(())
}

/// Records that a Computer's owner revoked a Bot's use of it.
pub(super) fn apply_grant_removed<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: ComputerGrantRemoved,
) -> Result<(), String> {
    let computer = state
        .computer(&data.computer)
        .ok_or("a Computer grant names an existing Computer")?;
    if !matches!(event.author, Author::User(author) if author == computer.owner) {
        return Err("a Computer grant removal comes from its owner".to_owned());
    }
    state.remove_computer_grant(&(data.computer, data.bot));
    Ok(())
}

impl State {
    /// Returns the Space's Desktop quotas, or the deployment defaults.
    #[must_use]
    pub fn desktop_limits(&self, defaults: (u32, u32)) -> (u32, u32) {
        self.desktop_quotas.unwrap_or(defaults)
    }

    /// Returns whether a Computer's owner granted this Bot its use.
    #[must_use]
    pub fn has_computer_grant(&self, computer: Id, bot: Id) -> bool {
        self.computer_grants.contains(&(computer, bot))
    }

    /// Returns the Computers a Bot may use beside its Home Computer, in the
    /// order the record created them.
    #[must_use]
    pub fn granted_computers(&self, bot: Id) -> Vec<Id> {
        self.computer_order
            .iter()
            .copied()
            .filter(|computer| self.has_computer_grant(*computer, bot))
            .collect()
    }

    /// Returns the Bots a Computer Grant lets use this Computer, ordered by
    /// identifier so two equal states answer the same list.
    #[must_use]
    pub fn granted_bots(&self, computer: Id) -> Vec<Id> {
        let mut bots: Vec<Id> = self
            .computer_grants
            .iter()
            .filter(|(granted, _)| *granted == computer)
            .map(|(_, bot)| *bot)
            .collect();
        bots.sort_by_key(Id::to_string);
        bots
    }
}
