//! On-demand Computer MCP discovery for one Run.
//!
//! Starts a pending Computer MCP server and folds its tools into the Run's
//! catalog, scrubbing any failure with the Run's token and Vault values.

use neha::id::Id;

use super::mcp::PendingComputerMcp;
use super::recorder::RunRecorder;

impl RunRecorder<'_> {
    /// Starts one pending Computer MCP server on demand and adds its tools to
    /// this Run's catalog.
    pub(super) async fn discover_pending_computer_server(
        &mut self,
        group: &PendingComputerMcp,
    ) -> Result<(), String> {
        {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| "the Space state is locked".to_owned())?;
            let Some(bot_view) = state.bots.get(&self.log.bot) else {
                return Err("the Bot is gone".to_owned());
            };
            let Some(run_view) = state.runs.get(&self.log.run) else {
                return Err("the run is gone".to_owned());
            };
            if crate::computer_access::home_computer(run_view, bot_view) != group.computer {
                return Err("the Computer MCP server belongs to another Computer".to_owned());
            }
            if !state.attended_for_management(run_view)
                || !neha_record::state::StateAccess::is_solo_owner_container(
                    &*state,
                    run_view.chat,
                    self.log.acting,
                )
            {
                return Err("this Run may not start a Computer MCP server".to_owned());
            }
            let Some(view) = state.computers.get(&group.computer) else {
                return Err("the Computer is gone".to_owned());
            };
            if !self.log.links().offers_computer_mcp(view, self.log.acting) {
                return Err("the Computer no longer offers Computer MCP".to_owned());
            }
            if self
                .log
                .links()
                .mcp_servers(group.computer)
                .iter()
                .all(|server| server.name != group.server)
            {
                return Err("the Computer MCP server is no longer configured".to_owned());
            }
        }
        let tools = if let Some(cached) = self
            .log
            .links()
            .mcp_cached_tools(group.computer, &group.server)
        {
            cached
        } else {
            // The shared Computer MCP list task owns the full startup
            // budget and broadcasts its terminal result. Awaiting it here
            // reuses the in-flight cold start instead of dropping a short
            // wait or starting a second list request.
            match self
                .log
                .links()
                .mcp_list(group.computer, &group.server)
                .await
            {
                Ok(tools) => tools,
                Err(error) => {
                    return Err(self
                        .scrubbed_computer_mcp_discovery_error(group.computer, &error)
                        .await);
                }
            }
        };
        let exposed = crate::run::computer_mcp_exposed_tools(group.computer, &group.server, tools);
        self.mcp.extend_computer_server(group, exposed);
        self.log
            .parts
            .unavailable_mcps
            .retain(|mcp| mcp.server_name != group.server_name);
        Ok(())
    }

    /// Scrubs one on-demand Computer MCP failure with the Run token and Vault
    /// values, bounded to the same detail size the prompt accepts.
    async fn scrubbed_computer_mcp_discovery_error(&self, computer: Id, error: &str) -> String {
        let run_token = self.log.plane.runtime.lock().ok().and_then(|runtime| {
            runtime
                .bot_tokens
                .iter()
                .find(|(_, binding)| binding.run == self.log.run)
                .map(|(token, _)| token.clone())
        });
        let scrubber = crate::run::redaction::computer_mcp_discovery_scrubber(
            self.log.state(),
            self.log.plane.store.as_ref(),
            Some(self.log.plane.secrets.as_ref()),
            self.log.acting,
            self.log.bot,
            Some(self.log.run),
            computer,
            run_token.as_deref(),
        )
        .await;
        let Some(scrubber) = scrubber else {
            return "the Computer MCP server failed and the error was withheld".to_owned();
        };
        let scrubbed = scrubber.text(error);
        let mut end = 512.min(scrubbed.len());
        while end > 0 && !scrubbed.is_char_boundary(end) {
            end -= 1;
        }
        scrubbed[..end].to_owned()
    }
}
