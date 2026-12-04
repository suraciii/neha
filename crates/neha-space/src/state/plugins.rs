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

use super::{PluginView, State};

/// Registers an installed Package as enabled.
pub(super) fn apply_installed(
    state: &mut State,
    event: &Event,
    data: PluginInstalled,
) -> Result<(), String> {
    if state.plugins.iter().any(|view| view.name == data.name) {
        return Err("a Space holds one package under each name".to_owned());
    }
    state.plugins.push(PluginView {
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
        skipped: Vec::new(),
        seq: event.seq,
    });
    Ok(())
}

/// Replaces an installed Package's metadata and component membership in place.
pub(super) fn apply_updated(
    state: &mut State,
    event: &Event,
    data: PluginUpdated,
) -> Result<(), String> {
    let position = state
        .plugins
        .iter()
        .position(|view| view.plugin == data.plugin)
        .ok_or("an updated package must exist")?;
    if state
        .plugins
        .iter()
        .any(|other| other.plugin != data.plugin && other.name == data.name)
    {
        return Err("a Space holds one package under each name".to_owned());
    }
    let view = &mut state.plugins[position];
    view.name = data.name;
    view.version = data.version;
    view.digest = data.digest;
    view.commit = data.commit;
    view.source = data.source;
    view.source_identity = data.source_identity;
    view.servers = data.servers;
    view.skills = data.skills;
    view.seq = event.seq;
    Ok(())
}

/// Keeps what the loader reported skipping for an installed Package.
pub(super) fn apply_reported(state: &mut State, data: PluginReported) -> Result<(), String> {
    let view = state
        .plugins
        .iter_mut()
        .find(|view| view.plugin == data.plugin)
        .ok_or("a reported package must exist")?;
    view.skipped = data.skipped;
    Ok(())
}

/// Removes a Package and the MCP servers and Skills it brought.
pub(super) fn apply_removed(state: &mut State, data: PluginRemoved) -> Result<(), String> {
    let position = state
        .plugins
        .iter()
        .position(|view| view.plugin == data.plugin)
        .ok_or("a removed package must exist")?;
    let removed = state.plugins.remove(position);
    state
        .mcps
        .retain(|server| !removed.servers.contains(&server.server));
    state
        .skills
        .retain(|skill| !removed.skills.contains(&skill.id));
    for bot in state.bots.values_mut() {
        bot.mcps.retain(|server| !removed.servers.contains(server));
        bot.skills.retain(|skill| !removed.skills.contains(skill));
    }
    Ok(())
}

/// Enables an installed Package.
pub(super) fn apply_enabled(state: &mut State, data: PluginEnabled) -> Result<(), String> {
    let plugin = state
        .plugins
        .iter_mut()
        .find(|view| view.plugin == data.plugin)
        .ok_or("an enabled package must exist")?;
    plugin.enabled = true;
    Ok(())
}

/// Disables an installed Package.
pub(super) fn apply_disabled(state: &mut State, data: PluginDisabled) -> Result<(), String> {
    let plugin = state
        .plugins
        .iter_mut()
        .find(|view| view.plugin == data.plugin)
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
