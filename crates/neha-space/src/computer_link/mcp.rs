//! Computer-local MCP server inventory, tool cache, failure cooldowns, and
//! coalesced in-flight tool-list discovery for [`ComputerLink`].
//!
//! All MCP inventory, error, cached tool list, cooldown, flight, and epoch
//! state lives behind one [`LinkMcpState`] mutex so greeting updates and
//! discovery answers commit atomically with zero torn intermediate state.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use neha::clock::ClockExt as _;
use neha::id::Id;
use neha_computer::channel::{HostFrame, McpServerInfo, McpServerState, McpToolInfo};
use tokio::sync::watch;

use super::{Answer, ComputerLink};

/// How long automatic discovery skips a Computer MCP server after a failure.
///
/// A broken local server must not cost ordinary chat a cold start every Run;
/// an explicit `load_tools` request still tries immediately.
pub const MCP_DISCOVERY_FAILURE_COOLDOWN: Duration = Duration::from_secs(30);

/// Returns at most `max_bytes` of `text`, ending on a character boundary.
pub(crate) fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The longest Computer MCP configuration error a greeting may report.
pub(crate) const MAX_MCP_ERROR_BYTES: usize = 1024;

/// Bounds one Computer MCP configuration error to a safe UTF-8 byte length.
pub(crate) fn bounded_mcp_error(error: Option<String>) -> Option<String> {
    error.map(|error| truncate_utf8_bytes(&error, MAX_MCP_ERROR_BYTES).to_owned())
}

/// The result of one shared Computer MCP tool-list cold start.
pub(super) type McpListResult = Result<Vec<McpToolInfo>, String>;
/// One receiver of a shared Computer MCP tool-list cold start.
pub(super) type McpListFlight = watch::Receiver<Option<McpListResult>>;

/// Tracks active `McpList` flights and the newest flight id per server so a
/// superseded non-live flight cannot overwrite a newer live flight's outcome.
#[derive(Default)]
pub(super) struct McpListFlights {
    pub(super) active: HashMap<String, McpListFlightEntry>,
    pub(super) latest_id: HashMap<String, u64>,
}

impl McpListFlights {
    fn clear(&mut self) {
        self.active.clear();
        self.latest_id.clear();
    }

    fn is_superseded(&self, server: &str, flight_id: Option<u64>) -> bool {
        let Some(fid) = flight_id else {
            return false;
        };
        self.latest_id
            .get(server)
            .is_some_and(|&latest| latest != fid)
    }
}

pub(super) struct McpListFlightEntry {
    pub(super) receiver: McpListFlight,
    /// Whether this flight asked the daemon to bypass its cached tool list.
    pub(super) live: bool,
    /// Unique request id for this flight so a stale drop guard never removes a
    /// newer flight that replaced it.
    pub(super) flight_id: u64,
}

/// Cohesive MCP inventory, tool cache, failure cooldown, and flight state for
/// one [`ComputerLink`].
#[derive(Default)]
pub(super) struct LinkMcpState {
    /// Greeting epoch; late answers from an older greeting never write caches,
    /// cooldowns, or snapshot state into the current one.
    pub(super) epoch: u64,
    /// The Computer-local MCP servers its greeting reported, by name,
    /// state, and known tool count (never commands or credentials).
    pub(super) servers: Vec<McpServerInfo>,
    /// Why the Computer's local `mcp.json` was refused, when the greeting
    /// reported the configuration unusable.
    pub(super) error: Option<String>,
    /// Tools last listed for each configured Computer MCP server. A cached
    /// list serves discovery without starting a cold server; an explicit
    /// on-demand load still asks the Computer when no list is cached.
    pub(super) tools: HashMap<String, Vec<McpToolInfo>>,
    /// When automatic discovery last failed for one server.
    pub(super) failed_at: HashMap<String, Instant>,
    /// The single in-flight `McpList` per configured server, with its shared
    /// completion broadcast. A server's cold start is never duplicated or
    /// cancelled by a caller's short discovery wait.
    pub(super) lists: McpListFlights,
}

impl ComputerLink {
    /// Records the Computer-local MCP servers one greeting reported.
    pub fn set_mcp_servers(&self, servers: Vec<McpServerInfo>) {
        // A new greeting may follow a reconnect or an `mcp.json` change: keep
        // only cached lists the greeting still reports as running with the
        // same tool count, let fixed configurations retry at once, and
        // invalidate every in-flight list answer from the previous greeting.
        let mut mcp = self.mcp.lock().expect("computer mcp lock");
        mcp.epoch = mcp.epoch.wrapping_add(1);
        mcp.lists.clear();
        mcp.tools.retain(|name, tools| {
            servers.iter().any(|entry| {
                &entry.name == name
                    && entry.state == McpServerState::Running
                    && entry.tool_count == Some(u32::try_from(tools.len()).unwrap_or(u32::MAX))
            })
        });
        mcp.failed_at.clear();
        mcp.servers = servers;
    }

    /// The Computer-local MCP servers this channel reported.
    #[must_use]
    pub fn mcp_servers(&self) -> Vec<McpServerInfo> {
        self.mcp.lock().expect("computer mcp lock").servers.clone()
    }

    /// Records why the Computer's `mcp.json` was refused, when it was.
    pub fn set_mcp_error(&self, error: Option<String>) {
        let mut mcp = self.mcp.lock().expect("computer mcp lock");
        if error.is_some() {
            mcp.epoch = mcp.epoch.wrapping_add(1);
            mcp.lists.clear();
            mcp.tools.clear();
            mcp.failed_at.clear();
        }
        mcp.error = error;
    }

    /// The configuration error this Computer's last greeting reported.
    #[must_use]
    pub fn mcp_error(&self) -> Option<String> {
        self.mcp.lock().expect("computer mcp lock").error.clone()
    }

    /// Returns the tools last listed for one configured server.
    #[must_use]
    pub fn mcp_cached_tools(&self, server: &str) -> Option<Vec<McpToolInfo>> {
        self.mcp
            .lock()
            .expect("computer mcp lock")
            .tools
            .get(server)
            .cloned()
    }

    /// Returns whether automatic discovery should skip one server after a
    /// recent failure.
    #[must_use]
    pub fn mcp_discovery_in_cooldown(&self, server: &str) -> bool {
        let now = self.clock.monotonic_now();
        self.mcp
            .lock()
            .expect("computer mcp lock")
            .failed_at
            .get(server)
            .is_some_and(|at| now.saturating_duration_since(*at) < MCP_DISCOVERY_FAILURE_COOLDOWN)
    }

    /// Records one successful tool-list answer for a server.
    pub fn mcp_note_tools(&self, server: &str, tools: &[McpToolInfo]) {
        let mut mcp = self.mcp.lock().expect("computer mcp lock");
        if !mcp.servers.iter().any(|entry| entry.name == server) {
            return;
        }
        mcp.tools.insert(server.to_owned(), tools.to_vec());
        mcp.failed_at.remove(server);
    }

    /// Records one failed automatic discovery for a server.
    pub fn mcp_note_discovery_failure(&self, server: &str) {
        let mut mcp = self.mcp.lock().expect("computer mcp lock");
        if !mcp.servers.iter().any(|entry| entry.name == server) {
            return;
        }
        mcp.failed_at
            .insert(server.to_owned(), self.clock.monotonic_now());
    }

    fn mcp_note_discovery_failure_at_epoch(
        &self,
        server: &str,
        epoch: u64,
        flight_id: Option<u64>,
    ) {
        let mut mcp = self.mcp.lock().expect("computer mcp lock");
        if mcp.epoch != epoch
            || mcp.lists.is_superseded(server, flight_id)
            || !mcp.servers.iter().any(|entry| entry.name == server)
        {
            return;
        }
        mcp.failed_at
            .insert(server.to_owned(), self.clock.monotonic_now());
    }

    /// Sends one configured Computer-local MCP server's list request.
    async fn mcp_list_request(&self, id: u64, server: &str, epoch: u64, refresh: bool) -> Answer {
        let mut guard = McpSnapshotGuard {
            link: self,
            server,
            done: false,
            epoch,
            flight_id: Some(id),
        };
        let answer = self
            .request(
                id,
                HostFrame::McpList {
                    id,
                    server: server.to_owned(),
                    refresh,
                },
            )
            .await;
        self.note_mcp_tools(server, &answer, epoch, Some(id));
        guard.done = true;
        answer
    }

    /// Returns the single in-flight tool-list task for one server, starting
    /// it with the full cold-start budget when none runs.
    ///
    /// The task owns the underlying RPC and broadcasts its terminal result.
    /// Callers await only this receiver; dropping a short discovery wait
    /// never drops or cancels the task.
    pub(super) fn mcp_list_flight(self: &Arc<Self>, server: &str) -> McpListFlight {
        self.mcp_list_flight_with_cache(server, true)
    }

    fn mcp_list_flight_with_cache(
        self: &Arc<Self>,
        server: &str,
        use_cache: bool,
    ) -> McpListFlight {
        let (sender, receiver, id, epoch, live) = {
            let mut mcp = self.mcp.lock().expect("computer mcp lock");
            if let Some(existing) = mcp.lists.active.get(server)
                && existing.receiver.borrow().is_none()
                && (use_cache || existing.live)
            {
                return existing.receiver.clone();
            }
            // The task writes the cache before it removes the flight, so a
            // caller that entered during that window must take the completed
            // result instead of starting a second cold start.
            if use_cache && let Some(tools) = mcp.tools.get(server).cloned() {
                let (_sender, receiver) = watch::channel(Some(Ok(tools)));
                return receiver;
            }
            let (sender, receiver) = watch::channel(None);
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let epoch = mcp.epoch;
            let live = !use_cache;
            mcp.lists.latest_id.insert(server.to_owned(), id);
            mcp.lists.active.insert(
                server.to_owned(),
                McpListFlightEntry {
                    receiver: receiver.clone(),
                    live,
                    flight_id: id,
                },
            );
            (sender, receiver, id, epoch, live)
        };
        let link = Arc::clone(self);
        let server_name = server.to_owned();
        let flight_guard = McpListFlightGuard {
            link: Arc::clone(&link),
            server: server_name.clone(),
            epoch,
            flight_id: id,
        };
        tokio::spawn(async move {
            let flight_guard = flight_guard;
            let outcome = link
                .clock
                .timeout(
                    neha::computer::COMPUTER_MCP_STARTUP_BUDGET,
                    link.mcp_list_request(id, &server_name, epoch, live),
                )
                .await;
            let result = match outcome {
                Ok(answer) => mcp_list_result(answer),
                Err(_) => {
                    // The guard marked the server failed when the full
                    // budget expired; record its cooldown and end the task.
                    link.mcp_note_discovery_failure_at_epoch(&server_name, epoch, Some(id));
                    Err("the Computer MCP server did not start in time".to_owned())
                }
            };
            // Remove the flight entry *before* waking waiters so an immediate
            // follow-up live test never observes this completed receiver.
            drop(flight_guard);
            let _ = sender.send(Some(result));
        });
        receiver
    }

    /// Waits for one configured server's single in-flight tool-list task.
    pub(crate) async fn mcp_list_shared(self: &Arc<Self>, server: &str) -> McpListResult {
        if let Some(tools) = self.mcp_cached_tools(server) {
            return Ok(tools);
        }
        let mut flight = self.mcp_list_flight(server);
        loop {
            if let Some(result) = flight.borrow_and_update().clone() {
                return result;
            }
            if flight.changed().await.is_err() {
                return Err("the Computer MCP list task ended unexpectedly".to_owned());
            }
        }
    }

    /// Lists one configured server live over the Computer channel without
    /// returning a cached tool list, coalescing only with an in-flight live
    /// list request for the same server.
    pub(crate) async fn mcp_list_live(self: &Arc<Self>, server: &str) -> McpListResult {
        let mut flight = self.mcp_list_flight_with_cache(server, false);
        loop {
            if let Some(result) = flight.borrow_and_update().clone() {
                return result;
            }
            if flight.changed().await.is_err() {
                return Err("the Computer MCP list task ended unexpectedly".to_owned());
            }
        }
    }

    /// Calls one tool of a configured Computer-local MCP server.
    pub async fn mcp_call(
        &self,
        id: u64,
        bot: Id,
        server: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Answer {
        let epoch = self.mcp.lock().expect("computer mcp lock").epoch;
        let mut guard = McpSnapshotGuard {
            link: self,
            server,
            done: false,
            epoch,
            flight_id: None,
        };
        let answer = self
            .request(
                id,
                HostFrame::McpCall {
                    id,
                    bot: bot.to_string(),
                    server: server.to_owned(),
                    tool: tool.to_owned(),
                    arguments,
                },
            )
            .await;
        self.note_mcp_call(server, &answer, epoch);
        guard.done = true;
        answer
    }

    /// Updates the greeting snapshot from one tool-list answer.
    ///
    /// The greeting is the only frame that announces which servers exist;
    /// listing a server's tools is the first time its state and tool count are
    /// known, so the Settings readout follows that answer rather than showing
    /// the greeting's idle placeholder forever.
    pub(super) fn note_mcp_tools(
        &self,
        server: &str,
        answer: &Answer,
        epoch: u64,
        flight_id: Option<u64>,
    ) {
        let mut mcp = self.mcp.lock().expect("computer mcp lock");
        if mcp.epoch != epoch || mcp.lists.is_superseded(server, flight_id) {
            return;
        }
        let Some(index) = mcp.servers.iter().position(|entry| entry.name == server) else {
            return;
        };
        match answer {
            Answer::McpTools { tools, error: None } => {
                let count = u32::try_from(tools.len()).unwrap_or(u32::MAX);
                mcp.tools.insert(server.to_owned(), tools.to_vec());
                mcp.failed_at.remove(server);
                mcp.servers[index].state = McpServerState::Running;
                mcp.servers[index].tool_count = Some(count);
            }
            Answer::McpTools { error: Some(_), .. } | Answer::Failed { .. } | Answer::Gone(_) => {
                mcp.tools.remove(server);
                mcp.failed_at
                    .insert(server.to_owned(), self.clock.monotonic_now());
                mcp.servers[index].state = McpServerState::Failed;
                mcp.servers[index].tool_count = None;
            }
            _ => {}
        }
    }

    /// Updates the greeting snapshot from one tool-call answer.
    fn note_mcp_call(&self, server: &str, answer: &Answer, epoch: u64) {
        let mut mcp = self.mcp.lock().expect("computer mcp lock");
        if mcp.epoch != epoch {
            return;
        }
        let Some(entry) = mcp.servers.iter_mut().find(|entry| entry.name == server) else {
            return;
        };
        match answer {
            Answer::McpResult { .. } => {
                entry.state = McpServerState::Running;
            }
            Answer::Failed { .. } | Answer::Gone(_) => {
                entry.state = McpServerState::Failed;
            }
            _ => {}
        }
    }

    /// Records that one MCP request ended without an answer (timeout, cancel,
    /// dropped future, or disconnect), so the readout does not keep claiming
    /// the server is running or serve stale cached tools.
    pub(super) fn note_mcp_failed(&self, server: &str, epoch: u64, flight_id: Option<u64>) {
        let mut mcp = self.mcp.lock().expect("computer mcp lock");
        if mcp.epoch != epoch || mcp.lists.is_superseded(server, flight_id) {
            return;
        }
        mcp.tools.remove(server);
        if let Some(entry) = mcp.servers.iter_mut().find(|entry| entry.name == server) {
            entry.state = McpServerState::Failed;
            entry.tool_count = None;
        }
    }
}

/// Marks one MCP request's snapshot outcome when its future is dropped before
/// an answer arrives (timeout, cancel, or channel loss).
struct McpSnapshotGuard<'a> {
    link: &'a ComputerLink,
    server: &'a str,
    done: bool,
    epoch: u64,
    flight_id: Option<u64>,
}

impl Drop for McpSnapshotGuard<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.link
                .note_mcp_failed(self.server, self.epoch, self.flight_id);
        }
    }
}

/// Removes a spawned list flight even if its task panics or is dropped before
/// a normal completion, but never removes a newer greeting epoch's or newer
/// live flight's entry.
pub(super) struct McpListFlightGuard {
    pub(super) link: Arc<ComputerLink>,
    pub(super) server: String,
    pub(super) epoch: u64,
    pub(super) flight_id: u64,
}

impl Drop for McpListFlightGuard {
    fn drop(&mut self) {
        let mut mcp = self.link.mcp.lock().expect("computer mcp lock");
        if mcp.epoch != self.epoch {
            return;
        }
        if mcp
            .lists
            .active
            .get(&self.server)
            .is_some_and(|entry| entry.flight_id == self.flight_id)
        {
            mcp.lists.active.remove(&self.server);
        }
    }
}

/// Converts one `McpList` answer into the result shared by its waiters.
fn mcp_list_result(answer: Answer) -> Result<Vec<McpToolInfo>, String> {
    match answer {
        Answer::McpTools { tools, error } => match error {
            Some(reason) => Err(reason),
            None => Ok(tools),
        },
        Answer::Failed(reason) | Answer::Gone(reason) => Err(reason),
        _ => Err("the Computer answered a Computer MCP list request unexpectedly".to_owned()),
    }
}
