//! How installed Packages appear in the Space's Plugin registry.
//!
//! Installing a Package records the components it carries and starts with
//! the Package enabled. A later report keeps what the loader skipped;
//! removal deletes the Package's MCP servers and Skills and every Bot's
//! enabled reference to them. Enable and disable change only availability.

use neha::record::{
    Event, PluginDisabled, PluginEnabled, PluginInstalled, PluginRemoved, PluginReported,
    PluginUpdated,
};

use neha::id::Id;

use super::{PluginView, State, StateAccess};

/// Registers an installed Package as enabled.
pub(super) fn apply_installed<S>(
    state: &mut S,
    event: &Event,
    data: PluginInstalled,
) -> Result<(), String>
where
    S: StateAccess,
{
    if state.plugins().any(|view| view.name == data.name) {
        return Err("a Space holds one package under each name".to_owned());
    }
    state.push_plugin(PluginView {
        plugin: data.plugin,
        name: data.name,
        version: data.version,
        digest: data.digest,
        commit: data.commit,
        source: data.source,
        source_identity: data.source_identity,
        enabled: true,
        servers: data.servers,
        skills: data.skills,
        mcp_outgoing_drafts: data.mcp_outgoing_drafts,
        mcp_outgoing_drafts_forced: data.mcp_outgoing_drafts_forced,
        skipped: Vec::new(),
        seq: event.seq,
    });
    Ok(())
}

/// Replaces an installed Package's metadata and component membership in place.
pub(super) fn apply_updated<S>(
    state: &mut S,
    event: &Event,
    data: PluginUpdated,
) -> Result<(), String>
where
    S: StateAccess,
{
    state
        .plugin(&data.plugin)
        .ok_or("an updated package must exist")?;
    if state
        .plugins()
        .any(|other| other.plugin != data.plugin && other.name == data.name)
    {
        return Err("a Space holds one package under each name".to_owned());
    }
    let view = state
        .plugin_mut(&data.plugin)
        .ok_or("an updated package must exist")?;
    view.name = data.name;
    view.version = data.version;
    view.digest = data.digest;
    view.commit = data.commit;
    view.source = data.source;
    view.source_identity = data.source_identity;
    view.servers = data.servers;
    view.skills = data.skills;
    view.mcp_outgoing_drafts = data.mcp_outgoing_drafts;
    view.mcp_outgoing_drafts_forced = data.mcp_outgoing_drafts_forced;
    view.seq = event.seq;
    Ok(())
}

/// Keeps what the loader reported skipping for an installed Package.
pub(super) fn apply_reported<S: StateAccess>(
    state: &mut S,
    data: PluginReported,
) -> Result<(), String> {
    let view = state
        .plugin_mut(&data.plugin)
        .ok_or("a reported package must exist")?;
    view.skipped = data.skipped;
    Ok(())
}

/// Removes a Package and the MCP servers and Skills it brought.
pub(super) fn apply_removed<S: StateAccess>(
    state: &mut S,
    data: PluginRemoved,
) -> Result<(), String> {
    let removed = state
        .remove_plugin(&data.plugin)
        .ok_or("a removed package must exist")?;
    state.retain_mcps(|server| !removed.servers.contains(&server.server));
    state.retain_skills(|skill| !removed.skills.contains(&skill.id));
    state.update_bots_where(
        |_, bot| {
            bot.mcps
                .iter()
                .any(|server| removed.servers.contains(server))
                || bot
                    .skills
                    .iter()
                    .any(|skill| removed.skills.contains(skill))
        },
        |_, bot| {
            bot.mcps.retain(|server| !removed.servers.contains(server));
            bot.skills.retain(|skill| !removed.skills.contains(skill));
        },
    );
    Ok(())
}

/// Enables an installed Package.
pub(super) fn apply_enabled<S: StateAccess>(
    state: &mut S,
    data: PluginEnabled,
) -> Result<(), String> {
    let plugin = state
        .plugin_mut(&data.plugin)
        .ok_or("an enabled package must exist")?;
    plugin.enabled = true;
    Ok(())
}

/// Disables an installed Package.
pub(super) fn apply_disabled<S: StateAccess>(
    state: &mut S,
    data: PluginDisabled,
) -> Result<(), String> {
    let plugin = state
        .plugin_mut(&data.plugin)
        .ok_or("a disabled package must exist")?;
    plugin.enabled = false;
    Ok(())
}

impl State {
    /// Returns whether the Space offers a package, or everything not from one.
    #[must_use]
    pub fn plugin_offers(&self, plugin: Option<Id>) -> bool {
        plugin.is_none_or(|plugin| {
            self.plugins
                .iter()
                .any(|view| view.plugin == plugin && view.enabled)
        })
    }
}
