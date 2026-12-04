//! How MCP servers enter a Space and become available to a Bot.
//!
//! A server belongs to the Space or to the User who connected it. Its
//! address is changed only by that connector, while any allowed User may
//! attach a personal credential without changing the server's scope. A
//! removal keeps the name and audience clients need after the server leaves,
//! and clears every Bot's enabled reference.

use neha::record::{
    Author, BotMcpDisabled, BotMcpEnabled, Event, McpScope, McpServerAdded, McpServerRemoved,
    McpServerUpdated,
};

use super::*;

/// Registers an MCP server and the User who connected it.
pub(super) fn apply_added(
    state: &mut State,
    event: &Event,
    data: McpServerAdded,
) -> Result<(), String> {
    let Author::User(by) = event.author else {
        return Err("an MCP server is connected by a User".to_owned());
    };
    if by != data.by {
        return Err("an MCP server is connected by its account".to_owned());
    }
    if state.mcps.len() >= super::MAX_MCP_SERVERS {
        return Err(format!(
            "a Space connects at most {} MCP servers",
            super::MAX_MCP_SERVERS
        ));
    }
    if state.mcps.iter().any(|view| view.name == data.name) {
        return Err("a Space holds one MCP server under each name".to_owned());
    }
    match data.scope {
        McpScope::User if data.user != Some(data.by) => {
            return Err("a User connects a server for themselves".to_owned());
        }
        // Who may connect a Space's server is the command's rule; the
        // projection only keeps what the record says.
        _ => {}
    }
    state.mcps.push(McpServerView {
        server: data.server,
        plugin: data.plugin,
        headers: data.headers,
        name: data.name,
        url: data.url,
        command: data.command,
        args: data.args,
        env: data.env,
        cwd: data.cwd,
        data_cwd: data.data_cwd,
        scope: data.scope,
        user: data.user,
        by,
        seq: event.seq,
    });
    Ok(())
}

/// Changes a server's address without changing its scope or owner.
pub(super) fn apply_updated(
    state: &mut State,
    event: &Event,
    data: McpServerUpdated,
) -> Result<(), String> {
    let Author::User(by) = event.author else {
        return Err("an MCP server is updated by a User".to_owned());
    };
    let position = state
        .mcps
        .iter()
        .position(|view| view.server == data.server)
        .ok_or("an updated server must exist")?;
    // The event's `scope` describes the credential change for the event
    // stream's visibility only: it is never the server's own scope. The
    // server's scope, user, connector, and package stay the ones the addition
    // recorded.
    let changes_configuration =
        data.url.is_some() || data.command.is_some() || data.headers.is_some();
    if changes_configuration
        && state.mcps[position].plugin.is_none()
        && state.mcps[position].by != by
    {
        return Err(
            "only the account that connected a server changes its configuration".to_owned(),
        );
    }
    let server = &mut state.mcps[position];
    if let Some(url) = data.url {
        if server.transport() != McpTransport::StreamableHttp {
            return Err("an MCP server update keeps its transport".to_owned());
        }
        server.url = Some(url);
    }
    if let Some(headers) = data.headers {
        if server.transport() != McpTransport::StreamableHttp {
            return Err("an HTTP header update names an HTTP MCP server".to_owned());
        }
        server.headers = headers;
    }
    if let Some(command) = data.command {
        if server.transport() != McpTransport::Stdio {
            return Err("an MCP server update keeps its transport".to_owned());
        }
        server.command = Some(command);
        server.args = data.args;
        server.env = data.env;
        server.cwd = data.cwd;
        server.data_cwd = data.data_cwd;
    }
    Ok(())
}

/// Removes a server and keeps the index a later cleanup reads.
pub(super) fn apply_removed(state: &mut State, data: McpServerRemoved) -> Result<(), String> {
    // Keep what a cleanup that names only the server needs before the view
    // leaves. A removal of a server the projection does not hold leaves the
    // index alone: a replay of the same removal is then idempotent, and a
    // historical record's odd shape does not fail the whole projection.
    if let Some(position) = state
        .mcps
        .iter()
        .position(|view| view.server == data.server)
    {
        let name = state.mcps[position].name.clone();
        let scope = state.mcps[position].scope;
        let user = state.mcps[position].user;
        state
            .removed_mcps
            .insert(data.server, RemovedMcpView { name, scope, user });
        state.mcps.remove(position);
        for bot in state.bots.values_mut() {
            bot.mcps.retain(|server| *server != data.server);
        }
    }
    Ok(())
}

/// Enables an MCP server for a Bot.
pub(super) fn apply_bot_enabled(state: &mut State, data: BotMcpEnabled) -> Result<(), String> {
    if !state.bots.contains_key(&data.bot) {
        return Err("an enabled server belongs to an existing Bot".to_owned());
    }
    if state.mcp(data.server).is_none() {
        return Err("an enabled server must exist".to_owned());
    }
    let bot = state
        .bots
        .get_mut(&data.bot)
        .ok_or("an enabled server belongs to an existing Bot")?;
    if !bot.mcps.contains(&data.server) {
        bot.mcps.push(data.server);
    }
    Ok(())
}

/// Disables an MCP server that is currently enabled for a Bot.
pub(super) fn apply_bot_disabled(state: &mut State, data: BotMcpDisabled) -> Result<(), String> {
    let bot = state
        .bots
        .get_mut(&data.bot)
        .ok_or("a disabled server belongs to an existing Bot")?;
    let position = bot
        .mcps
        .iter()
        .position(|server| *server == data.server)
        .ok_or("a disabled server must be enabled")?;
    bot.mcps.remove(position);
    Ok(())
}

impl State {
    /// Returns one MCP server.
    #[must_use]
    pub fn mcp(&self, server: Id) -> Option<&McpServerView> {
        self.mcps.iter().find(|view| view.server == server)
    }

    /// Returns the server with one name.
    #[must_use]
    pub fn mcp_named(&self, name: &str) -> Option<&McpServerView> {
        self.mcps.iter().find(|view| view.name == name)
    }

    /// Returns what a removed MCP server was, when the record removed it.
    ///
    /// The entry exists only to finish a cleanup that names the server; it is
    /// never how a server that is still connected is read.
    #[must_use]
    pub fn removed_mcp(&self, server: Id) -> Option<&RemovedMcpView> {
        self.removed_mcps.get(&server)
    }

    /// Returns the MCP servers a Bot may call for this acting User.
    ///
    /// A server the Space connected is every Bot's; a server a User connected
    /// is offered only while the Bot acts for that User.
    #[must_use]
    pub fn mcps_of(&self, bot: Id, acting: Id) -> Vec<&McpServerView> {
        let Some(view) = self.bots.get(&bot) else {
            return Vec::new();
        };
        view.mcps
            .iter()
            .filter_map(|server| self.mcp(*server))
            .filter(|server| match server.scope {
                McpScope::Space => true,
                McpScope::User => server.user == Some(acting),
            })
            .filter(|server| self.plugin_offers(server.plugin))
            .collect()
    }

    /// Whether the Bot and the acting User already called one server's tool.
    #[must_use]
    pub fn mcp_call_allowed(&self, bot: Id, acting: Id, server: Id, tool: &str) -> bool {
        self.mcp_calls
            .contains(&(bot, acting, server, tool.to_owned()))
    }
}
