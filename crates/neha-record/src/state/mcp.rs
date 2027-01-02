//! How MCP servers enter a Space and become available to a Bot.
//!
//! A server belongs to the Space or to the User who connected it. Its
//! address is changed only by that connector, while any allowed User may
//! attach a personal credential without changing the server's scope. A
//! removal keeps the name and audience clients need after the server leaves,
//! and clears every Bot's enabled reference.

use neha::record::{
    Author, BotMcpDisabled, BotMcpEnabled, Event, McpOAuthClientCleared, McpOAuthClientSet,
    McpScope, McpServerAdded, McpServerAuthRequired, McpServerRemoved, McpServerUpdated,
};

use super::*;

/// Registers an MCP server and the User who connected it.
pub(super) fn apply_added<S>(
    state: &mut S,
    event: &Event,
    data: McpServerAdded,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(by) = event.author else {
        return Err("an MCP server is connected by a User".to_owned());
    };
    if by != data.by {
        return Err("an MCP server is connected by its account".to_owned());
    }
    if state.mcps().count() >= super::MAX_MCP_SERVERS {
        return Err(format!(
            "a Space connects at most {} MCP servers",
            super::MAX_MCP_SERVERS
        ));
    }
    if state.mcps().any(|view| view.name == data.name) {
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
    state.push_mcp(McpServerView {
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
        oauth_client: None,
        user_oauth_clients: Default::default(),
        auth_required: false,
        seq: event.seq,
    });
    Ok(())
}

/// Records whether a package declared that this server's tools need a sign-in.
pub(super) fn apply_auth_required<S: StateAccess>(
    state: &mut S,
    data: McpServerAuthRequired,
) -> Result<(), String> {
    let Some(server) = state.mcp_mut(&data.server) else {
        return Err("an auth-required declaration belongs to an existing server".to_owned());
    };
    server.auth_required = data.auth_required;
    Ok(())
}

/// Changes a server's address without changing its scope or owner.
pub(super) fn apply_updated<S>(
    state: &mut S,
    event: &Event,
    data: McpServerUpdated,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(by) = event.author else {
        return Err("an MCP server is updated by a User".to_owned());
    };
    let server = state
        .mcp(&data.server)
        .ok_or("an updated server must exist")?;
    // The event's `scope` describes the credential change for the event
    // stream's visibility only: it is never the server's own scope. The
    // server's scope, user, connector, and package stay the ones the addition
    // recorded.
    let changes_configuration =
        data.url.is_some() || data.command.is_some() || data.headers.is_some();
    if changes_configuration && server.plugin.is_none() && server.by != by {
        return Err(
            "only the account that connected a server changes its configuration".to_owned(),
        );
    }
    let server = state
        .mcp_mut(&data.server)
        .ok_or("an updated server must exist")?;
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

/// Removes a server and clears every Bot's enabled reference.
pub(super) fn apply_removed<S: StateAccess>(
    state: &mut S,
    data: McpServerRemoved,
) -> Result<(), String> {
    if state.mcp(&data.server).is_some() {
        state.remove_mcp(&data.server);
        state.update_bots_where(
            |_, bot| bot.mcps.contains(&data.server),
            |_, bot| bot.mcps.retain(|server| *server != data.server),
        );
    }
    Ok(())
}

/// Records the public half of an OAuth client configured for a server: a
/// Space server's shared client, a personal server's owner client, or one
/// member's personal override on a Space server.
///
/// The secret stays in the Vault; the projection keeps only what every member
/// may read. A configuration that names a server the projection does not hold
/// is refused: an event cannot attach itself to a server the record never
/// registered.
pub(super) fn apply_oauth_client_set<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: McpOAuthClientSet,
) -> Result<(), String> {
    let Author::User(by) = event.author else {
        return Err("an OAuth client is configured by a User".to_owned());
    };
    if by != data.by {
        return Err("an OAuth client is configured by its account".to_owned());
    }
    // The event's `scope` decides the broadcast audience, not the server's
    // ownership: the server keeps the scope its addition recorded.
    let server = state
        .mcp_mut(&data.server)
        .ok_or("a configured OAuth client belongs to an existing server")?;
    if data.user.is_some() && server.scope != McpScope::Space {
        return Err("a personal OAuth client belongs to a Space server".to_owned());
    }
    let view = McpOAuthClientView {
        client_id: data.client_id,
        has_secret: data.has_secret,
        auth_method: data.auth_method,
        send_resource: data.send_resource,
        scopes: data.scopes,
        source: if data.user.is_some() {
            McpOAuthClientSource::User
        } else {
            McpOAuthClientSource::Space
        },
        generation: data.generation,
    };
    match data.user {
        Some(user) => {
            server.user_oauth_clients.insert(user, view);
        }
        None => {
            server.oauth_client = Some(view);
        }
    }
    Ok(())
}

/// Clears the OAuth client a server was configured with.
///
/// A clear is idempotent: clearing a server that already holds no client, or
/// one the projection no longer holds, changes nothing.
pub(super) fn apply_oauth_client_cleared<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: McpOAuthClientCleared,
) -> Result<(), String> {
    let Author::User(by) = event.author else {
        return Err("an OAuth client is cleared by a User".to_owned());
    };
    if by != data.by {
        return Err("an OAuth client is cleared by its account".to_owned());
    }
    if let Some(server) = state.mcp_mut(&data.server) {
        if data.user.is_some() && server.scope != McpScope::Space {
            return Err("a personal OAuth client belongs to a Space server".to_owned());
        }
        match data.user {
            Some(user) => {
                server.user_oauth_clients.remove(&user);
            }
            None => {
                server.oauth_client = None;
            }
        }
    }
    Ok(())
}

/// Enables an MCP server for a Bot.
pub(super) fn apply_bot_enabled<S: StateAccess>(
    state: &mut S,
    data: BotMcpEnabled,
) -> Result<(), String> {
    if state.bot(&data.bot).is_none() {
        return Err("an enabled server belongs to an existing Bot".to_owned());
    }
    if state.mcp(&data.server).is_none() {
        return Err("an enabled server must exist".to_owned());
    }
    let bot = state
        .bot_mut(&data.bot)
        .ok_or("an enabled server belongs to an existing Bot")?;
    if !bot.mcps.contains(&data.server) {
        bot.mcps.push(data.server);
    }
    Ok(())
}

/// Disables an MCP server that is currently enabled for a Bot.
pub(super) fn apply_bot_disabled<S: StateAccess>(
    state: &mut S,
    data: BotMcpDisabled,
) -> Result<(), String> {
    let bot = state
        .bot_mut(&data.bot)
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
        StateCollections::mcp(self, &server)
    }

    /// Returns the server with one name.
    #[must_use]
    pub fn mcp_named(&self, name: &str) -> Option<&McpServerView> {
        self.mcps.iter().find(|view| view.name == name)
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
}
