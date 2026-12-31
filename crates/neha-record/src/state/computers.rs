//! How Computer events build the Machines a Bot can act through.
//!
//! The record names a Computer's owner, kind, Workspace, and sharing. The
//! live view overlays whether its channel is online and what its worker or
//! handshake can do; this family owns only the durable parts and the rules
//! that keep a Computer consistent with the Bots assigned to it.

use neha::record::{
    Author, ComputerAppForegroundPolicySet, ComputerAppGrantRevoked, ComputerAppGrantSet,
    ComputerCreated, ComputerDeleted, ComputerGrantAdded, ComputerGrantRemoved, ComputerRenamed,
    ComputerSharing, ComputerUpdated, Event, LocalExecutionPolicy, LocalExecutionPolicySet,
};

use super::*;

/// Creates a Computer and its place in the roster.
pub(super) fn apply_created<S: StateAccess>(
    state: &mut S,
    data: ComputerCreated,
) -> Result<(), String> {
    let kind = data.kind.as_str().to_owned();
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
    let view = crate::entities::recorded_computer(
        data.computer,
        data.owner,
        kind,
        data.workspace,
        name,
        sharing,
        data.space,
        data.ssh,
        None,
        None,
    )
    .map_err(str::to_owned)?;
    state.insert_computer(data.computer, view);
    state.push_computer_order(data.computer);
    Ok(())
}

/// Changes a Computer's recorded settings as its owner.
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
    let local = computer.kind == "local";
    if !matches!(computer.kind.as_str(), "local" | "hosted" | "ssh") {
        return Err("only a Local, Hosted, or SSH Computer changes its settings".to_owned());
    }
    if local {
        // A Local Computer's sharing is fixed; its owner sets its working
        // directory and execution policy. A record that names the sharing it
        // already has (as the command writes it) still applies.
        if data.sharing != computer.sharing {
            return Err("a Local Computer's sharing cannot change".to_owned());
        }
        if data.ssh.is_some() {
            return Err("only an SSH Computer changes its connection settings".to_owned());
        }
    }
    if data.screen_geometry.is_some() && computer.kind != "hosted" {
        return Err("only a Hosted Computer has a screen resolution".to_owned());
    }
    if data.update_policy.is_some() && !local {
        return Err("only a Local Computer has an update policy".to_owned());
    }
    if computer.space && data.sharing == ComputerSharing::Exclusive {
        return Err("the Space Computer stays shared".to_owned());
    }
    if data.sharing == ComputerSharing::Exclusive && !local {
        // Home Bots and Granted Bots both hold the machine; the same Bot
        // counted twice is still one holder.
        let mut holders: std::collections::BTreeSet<Id> = state
            .bots()
            .filter(|bot| bot.computer == data.computer)
            .map(|bot| bot.id)
            .collect();
        holders.extend(
            state
                .computer_grants_iter()
                .filter(|(granted, _)| *granted == data.computer)
                .map(|(_, bot)| *bot),
        );
        if holders.len() > 1 {
            return Err("an exclusive Computer cannot hold more than one Bot".to_owned());
        }
    }
    let geometry_changed = {
        let computer = state
            .computer_mut(&data.computer)
            .ok_or("an updated Computer must exist")?;
        let ssh = computer.kind == "ssh";
        computer.sharing = data.sharing;
        if ssh && let Some(config) = data.ssh {
            computer.ssh = Some(config);
        }
        // A Local Computer's workspace and an SSH Computer's default remote
        // directory both travel in `workspace`.
        if (local || ssh)
            && let Some(workspace) = data.workspace
        {
            computer.working_dir = workspace;
        }
        // A record written before the setting existed reads the standard
        // tier, so setting the standard tier is not a change and moves no
        // generation.
        let current = computer.screen_geometry.unwrap_or_default();
        let geometry_changed = match data.screen_geometry {
            Some(geometry) if geometry != current => {
                computer.screen_geometry = Some(geometry);
                true
            }
            _ => false,
        };
        if let Some(policy) = data.update_policy {
            computer.update_policy = Some(policy);
        }
        geometry_changed
    };
    if geometry_changed {
        // The Bot desktops changed size under every Bot on this Computer, so
        // each screen's generation moves: an action a Bot decided from an old
        // picture must be refused until it takes a fresh screenshot.
        let bots: Vec<Id> = state
            .bots()
            .filter(|bot| bot.computer == data.computer)
            .map(|bot| bot.id)
            .collect();
        for bot in bots {
            let key = state.screen_key(data.computer, bot);
            *state.screen_generation_entry_or_default(key) += 1;
        }
    }
    Ok(())
}

/// Renames a Hosted, Local, or SSH Computer as its owner.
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
        .ok_or("a renamed Computer must exist")?;
    if !matches!(event.author, Author::User(author) if author == computer.owner) {
        return Err("a Computer rename comes from its owner".to_owned());
    }
    if !matches!(computer.kind.as_str(), "hosted" | "local" | "ssh") {
        return Err("only a Hosted, Local, or SSH Computer is renamed".to_owned());
    }
    // A Space Computer is the Space's own default Hosted Computer; every
    // other Computer, including a Local Space's own machine, is the owner's
    // to name.
    if computer.space && computer.kind == "hosted" {
        return Err("the Space Computer cannot be renamed".to_owned());
    }
    let computer = state
        .computer_mut(&data.computer)
        .ok_or("a renamed Computer must exist")?;
    computer.name = data.name;
    Ok(())
}

/// Deletes a Computer only after its Bots have moved elsewhere.
pub(super) fn apply_deleted<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &neha::record::Event,
    data: ComputerDeleted,
) -> Result<(), String>
where
    S: StateAccess,
    C: super::ColdAccess,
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
    state.retain_first_use_allowed(|(_, _, computer)| *computer != data.computer);
    state.retain_owner_computer_allowed(|(_, computer)| *computer != data.computer);
    state.retain_screen_generations(|(computer, _), _| *computer != data.computer);
    state.retain_run_app_access(|(_, computer, _)| *computer != data.computer);
    state.retain_run_app_foreground(|(_, computer, _)| *computer != data.computer);
    // Every folder name reserved on the removed Computer goes with it; a
    // permanent row would keep a future Computer with the same identifier from
    // reusing its folders.
    cold.delete_computer_bot_workspace_dirs(data.computer);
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
    if !matches!(computer.kind.as_str(), "local" | "ssh") {
        return Err(
            "only a Local Computer or an SSH Computer can be granted to a Bot in this version"
                .to_owned(),
        );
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
    let computer_kind = computer.kind.clone();
    let computer_owner = computer.owner;
    state.insert_computer_grant((data.computer, data.bot));
    // Version 2 marks an explicit owner Computer Grant (from Settings or the
    // Bot panel) naming that exact `(Bot, Computer)` pair, so it also settles
    // that Bot's first-use question on that Local machine. Historical v1
    // events and pairing auto-grants keep their v1 semantics so upgraded
    // Spaces stay replay-identical to hydrated projections.
    if event.version >= 2 && computer_kind == "local" {
        state.insert_first_use_allowed((data.bot, computer_owner, data.computer));
    }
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
    let computer_owner = computer.owner;
    state.remove_computer_grant(&(data.computer, data.bot));
    if event.version >= 2 {
        state.retain_first_use_allowed(|(bot, acting, computer)| {
            !(*bot == data.bot && *acting == computer_owner && *computer == data.computer)
        });
    }
    Ok(())
}

/// Records a Local or SSH Computer's owner's choice of execution policy.
///
/// The owner's consent is the machine's own setting: it applies to every Bot
/// that acts for the owner on that machine. Only the owner may record one, and
/// only for a Local or SSH Computer. A Local Computer accepts the three current
/// policies and folds a historical Paused record; an SSH Computer has no
/// first-use question, so it accepts only asking every time or running
/// directly.
pub(super) fn apply_execution_policy_set<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: LocalExecutionPolicySet,
) -> Result<(), String> {
    let computer = state
        .computer(&data.computer)
        .ok_or("an execution policy names an existing Computer")?;
    if !matches!(event.author, Author::User(author) if author == computer.owner) {
        return Err("a Computer's execution policy comes from its owner".to_owned());
    }
    let owner = computer.owner;
    let policy = match computer.kind.as_str() {
        // A record written while Paused existed still decodes to `Disabled`;
        // the machine now runs under the policy that value folds to, and the
        // view never carries the retired value.
        "local" => data.policy.effective(),
        "ssh" => match data.policy {
            LocalExecutionPolicy::Allow => LocalExecutionPolicy::Allow,
            LocalExecutionPolicy::AskEvery => LocalExecutionPolicy::AskEvery,
            LocalExecutionPolicy::AskFirst => {
                return Err(
                    "an SSH Computer cannot use ask_first; use allow or ask_every".to_owned(),
                );
            }
            LocalExecutionPolicy::Disabled => {
                return Err(
                    "an SSH Computer cannot use the removed Paused execution policy; use allow or ask_every"
                        .to_owned(),
                );
            }
        },
        _ => return Err("only a Local or SSH Computer has an execution policy".to_owned()),
    };
    state
        .computer_mut(&data.computer)
        .ok_or("an execution policy names an existing Computer")?
        .execution_policy = Some(policy);
    // A consent that lets every Bot run on the machine belongs only to the
    // Allow policy. Leaving Allow returns the machine to asking, so an older
    // "all my Bots" answer must not keep bypassing the new choice.
    if policy != LocalExecutionPolicy::Allow {
        state.retain_owner_computer_allowed(|(allowed_owner, computer)| {
            !(*allowed_owner == owner && *computer == data.computer)
        });
    }
    // Switching to "Ask once" asks the first-use question again right away:
    // the earlier per-Bot first-use answers were granted under the previous
    // policy and would otherwise keep every Bot running without a card.
    if policy == LocalExecutionPolicy::AskFirst {
        state.retain_first_use_allowed(|(_, acting, computer)| {
            !(*acting == owner && *computer == data.computer)
        });
    }
    Ok(())
}

/// Records that a Local Computer's owner allowed one application on it.
///
/// A later set for the same application replaces its name and foreground
/// reach while keeping the time the owner first allowed it. Only the owner of
/// a Local Computer records one.
pub(super) fn apply_app_grant_set<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: ComputerAppGrantSet,
) -> Result<(), String> {
    let computer = state
        .computer(&data.computer)
        .ok_or("an application grant names an existing Computer")?;
    if !matches!(event.author, Author::User(author) if author == computer.owner) {
        return Err("a Computer's application grant comes from its owner".to_owned());
    }
    if computer.kind != "local" {
        return Err("only a Local Computer records application grants".to_owned());
    }
    let view = state
        .computer_mut(&data.computer)
        .ok_or("an application grant names an existing Computer")?;
    if let Some(grant) = view
        .app_grants
        .iter_mut()
        .find(|grant| grant.app_id == data.app_id)
    {
        grant.app_name = data.app_name;
        grant.allow_foreground = data.allow_foreground;
    } else {
        view.app_grants.push(ComputerAppGrantView {
            app_id: data.app_id,
            app_name: data.app_name,
            allow_foreground: data.allow_foreground,
            granted_at: event.at,
        });
    }
    Ok(())
}

/// Records that a Local Computer's owner withdrew one application's grant.
///
/// Revoking an application with no grant changes nothing.
pub(super) fn apply_app_grant_revoked<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: ComputerAppGrantRevoked,
) -> Result<(), String> {
    let computer = state
        .computer(&data.computer)
        .ok_or("an application grant names an existing Computer")?;
    if !matches!(event.author, Author::User(author) if author == computer.owner) {
        return Err("a Computer's application grant removal comes from its owner".to_owned());
    }
    if computer.kind != "local" {
        return Err("only a Local Computer records application grants".to_owned());
    }
    if let Some(view) = state.computer_mut(&data.computer) {
        view.app_grants.retain(|grant| grant.app_id != data.app_id);
    }
    Ok(())
}

/// Records a Local Computer owner's choice of foreground consent policy.
pub(super) fn apply_app_foreground_policy_set<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: ComputerAppForegroundPolicySet,
) -> Result<(), String> {
    let computer = state
        .computer(&data.computer)
        .ok_or("a foreground policy names an existing Computer")?;
    if !matches!(event.author, Author::User(author) if author == computer.owner) {
        return Err("a Computer's foreground policy comes from its owner".to_owned());
    }
    if computer.kind != "local" {
        return Err("only a Local Computer has a foreground consent policy".to_owned());
    }
    state
        .computer_mut(&data.computer)
        .ok_or("a foreground policy names an existing Computer")?
        .require_foreground_consent = Some(data.require_foreground_consent);
    Ok(())
}

impl State {
    /// Returns how much a Local Computer's owner lets their Bots do there.
    ///
    /// An explicit policy is the owner's answer. A record written before the
    /// choice existed has none: the machine reads as `Allow` when the owner
    /// already allowed it for all their Bots and as `AskFirst` otherwise, so an
    /// upgrade never widens what an existing machine may do. An SSH Computer
    /// has no first-use question, so a record without a policy asks every
    /// time, and a value it cannot offer falls back there too.
    #[must_use]
    pub fn effective_local_execution_policy(
        &self,
        computer: &ComputerView,
    ) -> LocalExecutionPolicy {
        if computer.kind == "ssh" {
            return match computer
                .execution_policy
                .map(LocalExecutionPolicy::effective)
            {
                Some(LocalExecutionPolicy::Allow) => LocalExecutionPolicy::Allow,
                _ => LocalExecutionPolicy::AskEvery,
            };
        }
        computer
            .execution_policy
            .unwrap_or(
                if self
                    .owner_computer_allowed
                    .contains(&(computer.owner, computer.id))
                {
                    LocalExecutionPolicy::Allow
                } else {
                    LocalExecutionPolicy::AskFirst
                },
            )
            .effective()
    }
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
