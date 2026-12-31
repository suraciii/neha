//! Computer-local MCP servers the machine's owner configured.
//!
//! A Computer MCP server runs as a child process of this Computer (or of the
//! Hosted Worker container that hosts the Computer), with the machine's own
//! trust boundary: a Local Computer runs it natively without the Space's
//! Seatbelt or bubblewrap process sandbox, and a Hosted Worker runs it inside
//! its container. It never receives a Space Vault credential: the only
//! environment a server gets is a small safe allowlist of the machine's own
//! system variables plus the environment the machine's owner wrote into
//! `<computer_home>/mcp.json`.
//!
//! The configuration file is the owner's local authority. Only the owner can
//! read or replace it over the owner-only channel (channel version 27): the
//! daemon on the machine validates the complete table, saves it atomically
//! with owner-private permissions, and hot-reloads the servers. The Space
//! never writes the file itself and never records its contents. Its schema is
//! deliberately closed (`deny_unknown_fields`) and its Unix mode must stay
//! private to the owner (`0600`), so a loose file or a Space-shaped credential
//! field is refused before any process starts. No Space Vault credential ever
//! travels to this host or into a server's environment.

mod config;
mod process;
mod redact;
mod rpc;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::watch;

use crate::channel::{
    ComputerMcpServerConfig, McpServerInfo, McpServerState, McpToolInfo, McpToolResult,
};

pub use config::{
    CONFIG_FILE_NAME, DEFAULT_CALL_TIMEOUT_SECS, DEFAULT_IDLE_TIMEOUT_SECS,
    DEFAULT_STARTUP_TIMEOUT_SECS, HANDSHAKE_TIMEOUT, MAX_ARGS, MAX_CALL_TIMEOUT_SECS,
    MAX_CONFIG_BYTES, MAX_ENV, MAX_IDLE_TIMEOUT_SECS, MAX_MCP_CALL_TIMEOUT, MAX_NAME_CHARS,
    MAX_SERVERS, MAX_STARTUP_TIMEOUT_SECS, MCP_CALL_TIMEOUT, MIN_IDLE_TIMEOUT_SECS, McpConfig,
    ServerConfig, TIMEOUTS_FILE_NAME, add_server, config_from_servers, config_path, load_config,
    remove_server, save_config, timeouts_path, validate_config, validate_server,
    validate_server_name,
};
pub use rpc::{
    MAX_INPUT_SCHEMA_BYTES, MAX_RESULT_IMAGES, MAX_RESULT_TEXT_BYTES, MAX_RPC_LINE_BYTES,
    MAX_TOOL_DESCRIPTION_BYTES, MAX_TOOLS, MCP_PROTOCOL_VERSION, SUPPORTED_PROTOCOL_VERSIONS,
};

use process::{
    ProcessControl, attach_stderr, default_server_cwd, spawn_process, stderr_tail_after_drain,
};
use redact::{MCP_CONFIG_ERROR_OMITTED, redact_failure};
use rpc::{
    RpcFailure, handshake, list_pages, parse_call_result, rpc_call, stop_message, stopped,
    wait_stopped,
};

/// How long the idle reaper waits between checks.
const REAP_INTERVAL: Duration = Duration::from_secs(10);

/// One configured Computer MCP server's runtime state.
enum RuntimeState {
    /// Not started yet, or stopped after idle timeout.
    Idle,
    /// A live child process and its JSON-RPC streams.
    Running(Box<RunningServer>),
}

struct RunningServer {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    /// Cancel-safe bounded accumulator for incomplete stdout frames.
    ///
    /// Keeping bytes across a cancelled read makes line framing cancel-safe:
    /// a timeout may drop a pending read without losing half a frame.
    line_buffer: neha::mcp::LineFrameBuffer,
    next_id: u64,
    last_used: Instant,
    idle_timeout: Duration,
    startup_timeout: Duration,
    /// One deadline for the whole startup phase: initialize plus every
    /// `tools/list` page. Pages share this budget instead of resetting it.
    startup_deadline: Instant,
    call_timeout: Duration,
    /// The last bytes this server wrote to stderr, bounded and redacted.
    stderr: Arc<Mutex<String>>,
    /// Requests this client cancelled recently. MCP forbids a response to a
    /// cancelled request, but a server may still race one out; a late frame
    /// for such an id is dropped instead of proving the stream out of order.
    cancelled: VecDeque<u64>,
}

/// One configured server's slot.
struct ServerSlot {
    /// Identifies this slot's process control, so retiring a changed server
    /// can never touch a replacement slot that reuses its name.
    id: u64,
    config: ServerConfig,
    /// Whether a configuration replacement removed or changed this slot.
    ///
    /// A request that already took this slot's handle checks it before
    /// starting or using a process, so a removed server cannot be revived
    /// after the owner's save.
    retired: AtomicBool,
    runtime: AsyncMutex<RuntimeState>,
    control: Mutex<Option<Arc<ProcessControl>>>,
    running: AtomicBool,
    failed: AtomicBool,
    /// `u32::MAX` means the tool count is not known yet.
    tool_count: AtomicU32,
    /// The last successfully listed tools. Keeping them lets a later Run's
    /// discovery reuse the list without starting an idle-stopped server
    /// (such as a cold `npx`) again; only a real `tools/call` starts it.
    tools: Mutex<Option<Vec<McpToolInfo>>>,
}

fn new_slot(id: u64, config: ServerConfig) -> Arc<ServerSlot> {
    Arc::new(ServerSlot {
        id,
        config,
        retired: AtomicBool::new(false),
        runtime: AsyncMutex::new(RuntimeState::Idle),
        control: Mutex::new(None),
        running: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        tool_count: AtomicU32::new(u32::MAX),
        tools: Mutex::new(None),
    })
}

/// A cancellation token for one in-flight request.
struct CancelToken {
    sender: watch::Sender<bool>,
    cancelled: AtomicBool,
    /// The request this token belongs to, when it is a request token rather
    /// than the host-wide shutdown token. Test hooks match on this so only
    /// the installed request can pause.
    #[cfg_attr(not(test), allow(dead_code))]
    request_id: Option<u64>,
}

impl CancelToken {
    fn new() -> Self {
        let (sender, _) = watch::channel(false);
        Self {
            sender,
            cancelled: AtomicBool::new(false),
            request_id: None,
        }
    }

    fn for_request(request_id: u64) -> Self {
        let mut token = Self::new();
        token.request_id = Some(request_id);
        token
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.sender.send_replace(true);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let mut receiver = self.sender.subscribe();
        if *receiver.borrow() {
            return;
        }
        while receiver.changed().await.is_ok() {
            if *receiver.borrow() {
                return;
            }
        }
    }
}

struct HostInner {
    directory: PathBuf,
    /// The default server working directory when a server names no `cwd`.
    /// Never the configuration directory itself, which holds the machine's
    /// pairing credentials.
    default_cwd: PathBuf,
    /// The current server table and the refusal of the last load or save.
    ///
    /// The owner may replace the table at any time over the owner-only
    /// channel, so every reader takes this lock briefly and releases it before
    /// awaiting a server process.
    config: Mutex<ConfigState>,
    /// Request registration and early cancellation share one lock: `cancel`
    /// and `begin_request` are linearized so a cancellation that arrives
    /// while a request is being registered can never fall between them.
    requests: Mutex<Requests>,
    /// Cancelled once by `shutdown`; every RPC read and write selects on it,
    /// so a blocked frame write or line read stops with the host.
    shutdown_token: CancelToken,
    /// Live server process controls by slot id, so a replacement slot that
    /// reuses a retired server's name never shares its control entry.
    controls: Mutex<HashMap<u64, Arc<ProcessControl>>>,
    shutdown: AtomicBool,
    next_slot_id: AtomicU64,
    /// How long a cancelled or timed-out call waits for the server to settle
    /// before treating the connection as dirty.
    cancel_grace: Duration,
    /// The test-only rendezvous points installed on this host.
    #[cfg(test)]
    test_hooks: HostTestHooks,
    #[cfg(any(test, feature = "test-support"))]
    tasks_spawned: std::sync::atomic::AtomicUsize,
    #[cfg(any(test, feature = "test-support"))]
    tasks_reaped: std::sync::atomic::AtomicUsize,
}

struct ConfigState {
    config_error: Option<String>,
    slots: BTreeMap<String, Arc<ServerSlot>>,
}

#[derive(Default)]
struct Requests {
    active: HashMap<u64, Arc<CancelToken>>,
    early: VecDeque<u64>,
}

/// Deterministic test rendezvous points for the cancellation windows.
///
/// Each host owns its own hooks; a hook is installed once, reached once, and
/// taken by the first call, so only the test that installs it on that host can
/// block there.
#[cfg(test)]
type BeginPause = (Arc<std::sync::Barrier>, Arc<std::sync::Barrier>);
#[cfg(test)]
type BarrierPause = (Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>);
#[cfg(test)]
type AfterBeginPause = (u64, Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>);

/// The test-only rendezvous points installed on one [`McpHost`].
#[cfg(test)]
#[derive(Default)]
struct HostTestHooks {
    begin_request_pause: Mutex<Option<(u64, BeginPause)>>,
    after_begin_pause: Mutex<Option<AfterBeginPause>>,
    write_pause: Mutex<Option<(u64, BarrierPause)>>,
    call_wait_notify: Mutex<Option<(u64, tokio::sync::oneshot::Sender<()>)>>,
}

#[cfg(test)]
impl HostTestHooks {
    /// Arms the registration pause for one request id.
    #[cfg_attr(windows, allow(dead_code))]
    fn arm_begin_request(&self, request_id: u64) -> BeginPause {
        let pair = (
            Arc::new(std::sync::Barrier::new(2)),
            Arc::new(std::sync::Barrier::new(2)),
        );
        *self
            .begin_request_pause
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some((request_id, pair.clone()));
        pair
    }

    /// Holds registration for the armed request while a test interleaves a
    /// cancellation.
    fn wait_begin_request(&self, request_id: u64) {
        let hook = {
            let mut slot = self
                .begin_request_pause
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if slot.as_ref().is_some_and(|(id, _)| *id == request_id) {
                slot.take().map(|(_, pair)| pair)
            } else {
                None
            }
        };
        if let Some((entered, release)) = hook {
            entered.wait();
            release.wait();
        }
    }

    /// Arms the pause after registration for one request id.
    #[cfg_attr(windows, allow(dead_code))]
    fn arm_after_begin(&self, request_id: u64) -> BarrierPause {
        let pair = (
            Arc::new(tokio::sync::Barrier::new(2)),
            Arc::new(tokio::sync::Barrier::new(2)),
        );
        *self
            .after_begin_pause
            .lock()
            .unwrap_or_else(|error| error.into_inner()) =
            Some((request_id, pair.0.clone(), pair.1.clone()));
        pair
    }

    /// Holds a registered request after registration while a test observes its
    /// cancellation.
    async fn wait_after_begin(&self, request_id: u64) {
        let hook = {
            let mut slot = self
                .after_begin_pause
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if slot.as_ref().is_some_and(|(id, _, _)| *id == request_id) {
                slot.take().map(|(_, entered, release)| (entered, release))
            } else {
                None
            }
        };
        if let Some((entered, release)) = hook {
            entered.wait().await;
            release.wait().await;
        }
    }

    /// Arms the pause before the next request write for one request id.
    #[cfg_attr(windows, allow(dead_code))]
    fn arm_write(&self, request_id: u64) -> BarrierPause {
        let pair = (
            Arc::new(tokio::sync::Barrier::new(2)),
            Arc::new(tokio::sync::Barrier::new(2)),
        );
        *self
            .write_pause
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some((request_id, pair.clone()));
        pair
    }

    /// Holds one request's write while a test interleaves a cancellation.
    async fn wait_write(&self, request_id: Option<u64>) {
        let Some(request_id) = request_id else {
            return;
        };
        let hook = {
            let mut slot = self
                .write_pause
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if slot.as_ref().is_some_and(|(id, _)| *id == request_id) {
                slot.take().map(|(_, pair)| pair)
            } else {
                None
            }
        };
        if let Some((entered, release)) = hook {
            entered.wait().await;
            release.wait().await;
        }
    }

    /// Arms a one-shot notice for when one request reaches the runtime lock.
    #[cfg_attr(windows, allow(dead_code))]
    fn arm_call_wait(&self, request_id: u64) -> tokio::sync::oneshot::Receiver<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        *self
            .call_wait_notify
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some((request_id, sender));
        receiver
    }

    /// Tells a test that one request is about to wait for the runtime lock.
    fn notify_call_waiting(&self, request_id: u64) {
        let sender = {
            let mut slot = self
                .call_wait_notify
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if slot.as_ref().is_some_and(|(id, _)| *id == request_id) {
                slot.take().map(|(_, sender)| sender)
            } else {
                None
            }
        };
        if let Some(sender) = sender {
            let _ = sender.send(());
        }
    }
}

impl Drop for HostInner {
    fn drop(&mut self) {
        let controls: Vec<Arc<ProcessControl>> = self
            .controls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .cloned()
            .collect();
        for control in controls {
            control.kill_sync();
        }
    }
}

/// Returns the owner-editable configuration for one server table.
#[must_use]
fn wire_entries(slots: &BTreeMap<String, Arc<ServerSlot>>) -> Vec<ComputerMcpServerConfig> {
    slots
        .iter()
        .map(|(name, slot)| slot.config.to_wire(name))
        .collect()
}

/// The Computer-local MCP host of one daemon connection or CLI test.
#[derive(Clone)]
pub struct McpHost {
    inner: Arc<HostInner>,
}

impl McpHost {
    /// Opens the host for one Computer configuration directory.
    ///
    /// An invalid `mcp.json` does not stop the daemon: the host keeps the
    /// readable reason and refuses Computer MCP requests until the file is
    /// fixed, while every other Computer tool keeps working.
    #[must_use]
    pub fn open(directory: impl Into<PathBuf>) -> Self {
        Self::open_with_default_cwd(directory, None)
    }

    /// Opens the host for one Computer configuration directory with an
    /// explicit default server working directory (the daemon's Workspace).
    #[must_use]
    pub fn open_with_default_cwd(
        directory: impl Into<PathBuf>,
        workspace: Option<PathBuf>,
    ) -> Self {
        let directory = directory.into();
        let default_cwd = default_server_cwd(&directory, workspace);
        match load_config(&directory) {
            Ok(config) => Self::from_config_inner(directory, default_cwd, config),
            Err(error) => Self::unusable(directory, default_cwd, error),
        }
    }

    /// Opens the host from an already validated configuration.
    #[must_use]
    pub fn from_config(directory: impl Into<PathBuf>, config: McpConfig) -> Self {
        let directory = directory.into();
        let default_cwd = default_server_cwd(&directory, None);
        Self::from_config_inner(directory, default_cwd, config)
    }

    /// A host whose configuration directory could not be determined.
    ///
    /// It refuses every Computer MCP request with the given reason and never
    /// falls back to a Bot-writable Workspace path.
    #[must_use]
    pub fn unavailable(reason: impl Into<String>) -> Self {
        let directory = PathBuf::new();
        Self::unusable(directory.clone(), std::env::temp_dir(), reason.into())
    }

    fn from_config_inner(directory: PathBuf, default_cwd: PathBuf, config: McpConfig) -> Self {
        let mut next_slot_id = 0_u64;
        let slots = config
            .servers
            .into_iter()
            .map(|(name, server)| {
                let id = next_slot_id;
                next_slot_id += 1;
                (name, new_slot(id, server))
            })
            .collect();
        Self {
            inner: Arc::new(HostInner {
                directory,
                default_cwd,
                config: Mutex::new(ConfigState {
                    config_error: None,
                    slots,
                }),
                requests: Mutex::new(Requests::default()),
                shutdown_token: CancelToken::new(),
                controls: Mutex::new(HashMap::new()),
                shutdown: AtomicBool::new(false),
                next_slot_id: AtomicU64::new(next_slot_id),
                cancel_grace: rpc::DEFAULT_CANCEL_GRACE,
                #[cfg(test)]
                test_hooks: HostTestHooks::default(),
                #[cfg(any(test, feature = "test-support"))]
                tasks_spawned: std::sync::atomic::AtomicUsize::new(0),
                #[cfg(any(test, feature = "test-support"))]
                tasks_reaped: std::sync::atomic::AtomicUsize::new(0),
            }),
        }
    }

    fn unusable(directory: PathBuf, default_cwd: PathBuf, error: String) -> Self {
        Self {
            inner: Arc::new(HostInner {
                directory,
                default_cwd,
                config: Mutex::new(ConfigState {
                    config_error: Some(error),
                    slots: BTreeMap::new(),
                }),
                requests: Mutex::new(Requests::default()),
                shutdown_token: CancelToken::new(),
                controls: Mutex::new(HashMap::new()),
                shutdown: AtomicBool::new(false),
                next_slot_id: AtomicU64::new(0),
                cancel_grace: rpc::DEFAULT_CANCEL_GRACE,
                #[cfg(test)]
                test_hooks: HostTestHooks::default(),
                #[cfg(any(test, feature = "test-support"))]
                tasks_spawned: std::sync::atomic::AtomicUsize::new(0),
                #[cfg(any(test, feature = "test-support"))]
                tasks_reaped: std::sync::atomic::AtomicUsize::new(0),
            }),
        }
    }

    /// Configures how long a cancelled or timed-out call waits for a server to
    /// settle its pending request before its connection is stopped.
    ///
    /// Defaults to 3 seconds (`rpc::DEFAULT_CANCEL_GRACE`).
    #[must_use]
    pub fn with_cancel_grace(mut self, cancel_grace: Duration) -> Self {
        Arc::get_mut(&mut self.inner)
            .expect("with_cancel_grace requires an unshared McpHost")
            .cancel_grace = cancel_grace;
        self
    }

    #[cfg(test)]
    #[cfg_attr(windows, allow(dead_code))]
    pub(super) fn cancel_grace(&self) -> Duration {
        self.inner.cancel_grace
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn record_task_spawned(&self) {
        self.inner.tasks_spawned.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn record_task_reaped(&self) {
        self.inner.tasks_reaped.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[cfg_attr(not(all(unix, feature = "test-support")), allow(dead_code))]
    pub fn task_counts_for_test(&self) -> (usize, usize) {
        (
            self.inner.tasks_spawned.load(Ordering::SeqCst),
            self.inner.tasks_reaped.load(Ordering::SeqCst),
        )
    }

    /// Arms the registration pause for one request on this host. Tests only.
    #[cfg(test)]
    #[cfg_attr(windows, allow(dead_code))]
    fn pause_begin_request_for_test(&self, request_id: u64) -> BeginPause {
        self.inner.test_hooks.arm_begin_request(request_id)
    }

    /// Arms the pause after registration for one request on this host.
    #[cfg(test)]
    #[cfg_attr(windows, allow(dead_code))]
    fn pause_call_after_begin_for_test(&self, request_id: u64) -> BarrierPause {
        self.inner.test_hooks.arm_after_begin(request_id)
    }

    /// Arms the write pause for one request on this host. Tests only.
    #[cfg(test)]
    #[cfg_attr(windows, allow(dead_code))]
    fn pause_write_for_test(&self, request_id: u64) -> BarrierPause {
        self.inner.test_hooks.arm_write(request_id)
    }

    /// Arms a notice for when one request reaches the runtime lock.
    #[cfg(test)]
    #[cfg_attr(windows, allow(dead_code))]
    fn notify_call_wait_for_test(&self, request_id: u64) -> tokio::sync::oneshot::Receiver<()> {
        self.inner.test_hooks.arm_call_wait(request_id)
    }

    /// The directory whose `mcp.json` this host reads.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.inner.directory
    }

    /// Why `mcp.json` was refused, when it was.
    #[must_use]
    pub fn config_error(&self) -> Option<String> {
        self.inner
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .config_error
            .clone()
    }

    /// The configured servers and their current state.
    ///
    /// Carries only names, state, and known tool counts: never a command,
    /// argument, working directory, or environment value.
    #[must_use]
    pub fn servers(&self) -> Vec<McpServerInfo> {
        let slots = self
            .inner
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .slots
            .clone();
        slots
            .iter()
            .map(|(name, slot)| {
                let state = if slot.running.load(Ordering::SeqCst) {
                    McpServerState::Running
                } else if slot.failed.load(Ordering::SeqCst) {
                    McpServerState::Failed
                } else {
                    McpServerState::Idle
                };
                let count = slot.tool_count.load(Ordering::SeqCst);
                McpServerInfo {
                    name: name.clone(),
                    state,
                    tool_count: (count != u32::MAX).then_some(count),
                }
            })
            .collect()
    }

    /// Returns the complete owner-editable configuration this host serves.
    ///
    /// # Errors
    ///
    /// Returns the readable configuration refusal when the last load failed,
    /// so Settings can show why instead of an empty server table.
    pub fn config_entries(&self) -> Result<Vec<ComputerMcpServerConfig>, String> {
        let config = self
            .inner
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(error) = &config.config_error {
            return Err(error.clone());
        }
        Ok(wire_entries(&config.slots))
    }

    /// Replaces the owner's Computer MCP servers, saves them atomically, and
    /// hot-reloads the running servers.
    ///
    /// A validation or save failure leaves the current table, its running
    /// processes, and any configuration error untouched. On success an
    /// unchanged server keeps its live process and cached tools; a removed or
    /// changed server is retired and its process group stopped; a new or
    /// changed entry starts idle on its first request.
    ///
    /// # Errors
    ///
    /// Returns a readable reason when the table fails validation, when this
    /// host has no writable configuration directory, when the host is shutting
    /// down, or when the atomic save fails.
    pub async fn replace_config(
        &self,
        servers: &[ComputerMcpServerConfig],
    ) -> Result<Vec<ComputerMcpServerConfig>, String> {
        if self.inner.shutdown.load(Ordering::SeqCst) {
            return Err("this Computer is shutting down".to_owned());
        }
        if self.inner.directory.as_os_str().is_empty() {
            return Err(
                "this Computer has no configuration directory to store its MCP servers".to_owned(),
            );
        }
        let config = config_from_servers(servers)?;
        save_config(&self.inner.directory, &config)?;
        let retired = self.install_config(config);
        for slot in retired {
            retire_slot(&self.inner, &slot).await;
        }
        self.config_entries()
    }

    /// Swaps one validated server table into the host, returning the slots it
    /// retired so the caller can stop their processes.
    fn install_config(&self, config: McpConfig) -> Vec<Arc<ServerSlot>> {
        let mut state = self
            .inner
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut previous = std::mem::take(&mut state.slots);
        let mut next = BTreeMap::new();
        let mut retired = Vec::new();
        for (name, server) in config.servers {
            match previous.remove(&name) {
                Some(existing) if existing.config == server => {
                    next.insert(name, existing);
                }
                Some(existing) => {
                    existing.retired.store(true, Ordering::SeqCst);
                    retired.push(existing);
                    let id = self.inner.next_slot_id.fetch_add(1, Ordering::SeqCst);
                    next.insert(name, new_slot(id, server));
                }
                None => {
                    let id = self.inner.next_slot_id.fetch_add(1, Ordering::SeqCst);
                    next.insert(name, new_slot(id, server));
                }
            }
        }
        for (_, slot) in previous {
            slot.retired.store(true, Ordering::SeqCst);
            retired.push(slot);
        }
        state.slots = next;
        state.config_error = None;
        retired
    }

    /// A stable snapshot of the current slots, taken under the configuration
    /// lock and released before any process is awaited.
    fn slot_snapshot(&self) -> Vec<Arc<ServerSlot>> {
        self.inner
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .slots
            .values()
            .cloned()
            .collect()
    }

    /// Requests cancellation of one in-flight tool call or list request.
    pub fn cancel(&self, request_id: u64) {
        let mut requests = self
            .inner
            .requests
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(token) = requests.active.get(&request_id).cloned() {
            drop(requests);
            token.cancel();
            return;
        }
        if !requests.early.contains(&request_id) {
            if requests.early.len() >= 64 {
                requests.early.pop_front();
            }
            requests.early.push_back(request_id);
        }
    }

    /// Lists the tools of one configured server, starting it lazily.
    ///
    /// # Errors
    ///
    /// Returns a readable failure when the configuration is unusable, the
    /// server is unknown, cannot start, or does not answer.
    pub async fn list_tools(&self, server: &str) -> Result<Vec<McpToolInfo>, String> {
        self.list_tools_inner(None, server, false).await
    }

    /// Lists one configured server's tools for one cancellable request.
    ///
    /// A Space request carries its channel id so `Cancel` stops a queued call
    /// or a `tools/list` the server has not finished.
    pub async fn list_tools_request(
        &self,
        request_id: u64,
        server: &str,
    ) -> Result<Vec<McpToolInfo>, String> {
        self.list_tools_inner(Some(request_id), server, false).await
    }

    /// Lists one configured server's tools for one cancellable request,
    /// optionally bypassing the daemon's cached tool list to probe the server
    /// live (starting it if idle or restarting it if it exited).
    pub async fn list_tools_request_with_refresh(
        &self,
        request_id: u64,
        server: &str,
        refresh: bool,
    ) -> Result<Vec<McpToolInfo>, String> {
        self.list_tools_inner(Some(request_id), server, refresh)
            .await
    }

    async fn list_tools_inner(
        &self,
        request_id: Option<u64>,
        server: &str,
        refresh: bool,
    ) -> Result<Vec<McpToolInfo>, String> {
        self.ready()?;
        let slot = self.slot(server)?;
        if slot.retired.load(Ordering::SeqCst) {
            return Err(format!(
                "the Computer MCP server {server:?} is no longer configured"
            ));
        }
        let token = match request_id {
            Some(id) => Some(self.begin_request(id)?),
            None => None,
        };
        let mut guard = CallGuard {
            host: self,
            request_id,
            slot: Arc::clone(&slot),
            armed: false,
        };
        if token.as_ref().is_some_and(|token| token.is_cancelled()) {
            return Err("the MCP call was cancelled".to_owned());
        }
        // A cached list serves later discovery without starting a cold server,
        // unless the caller asked for a live refresh probe.
        if !refresh
            && let Some(tools) = slot
                .tools
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone()
        {
            return Ok(tools);
        }
        let result = {
            let mut state = {
                let lock = slot.runtime.lock();
                tokio::pin!(lock);
                tokio::select! {
                    biased;
                    _ = wait_stopped(token.as_deref(), &self.inner.shutdown_token) => {
                        return Err(stop_message(token.as_deref(), &self.inner.shutdown_token));
                    }
                    state = &mut lock => state,
                }
            };
            self.ready()?;
            if token.as_ref().is_some_and(|token| token.is_cancelled()) {
                return Err("the MCP call was cancelled".to_owned());
            }
            // The runtime lock is held, so no other request is in flight on
            // this server; from here on a dropped caller may stop the process
            // group. Cancellation while waiting for the lock above never arms.
            guard.armed = true;
            let started = match self
                .ensure_running(server, &slot, &mut state, token.as_deref())
                .await
            {
                Ok(started) => started,
                Err(error) => {
                    guard.armed = false;
                    return Err(error);
                }
            };
            if !started && let RuntimeState::Running(running) = &mut *state {
                // Reusing a live server for a new discovery gets a fresh
                // startup window; a freshly started one keeps the deadline
                // shared with initialize.
                running.startup_deadline = Instant::now() + running.startup_timeout;
            }
            let listed = match &mut *state {
                RuntimeState::Running(running) => {
                    list_pages(
                        running,
                        token.as_deref(),
                        &self.inner.shutdown_token,
                        #[cfg(test)]
                        &self.inner.test_hooks,
                    )
                    .await
                }
                RuntimeState::Idle => Err(RpcFailure::Transport(
                    "the MCP server did not start".to_owned(),
                )),
            };
            match listed {
                Ok(tools) => {
                    guard.armed = false;
                    if let RuntimeState::Running(running) = &mut *state {
                        running.last_used = Instant::now();
                    }
                    slot.failed.store(false, Ordering::SeqCst);
                    slot.tool_count.store(
                        u32::try_from(tools.len()).unwrap_or(u32::MAX),
                        Ordering::SeqCst,
                    );
                    *slot.tools.lock().unwrap_or_else(|error| error.into_inner()) =
                        Some(tools.clone());
                    Ok(tools)
                }
                Err(failure) => {
                    guard.armed = false;
                    let kills = failure.kills_server();
                    let cancelled = matches!(&failure, RpcFailure::Cancelled { .. });
                    let tail = stderr_tail_after_drain(&state).await;
                    let message =
                        attach_stderr(&slot.config, failure.into_message(), tail.as_deref());
                    *slot.tools.lock().unwrap_or_else(|error| error.into_inner()) = None;
                    if kills {
                        stop_running(&self.inner, &slot, state).await;
                        slot.tool_count.store(u32::MAX, Ordering::SeqCst);
                        if !cancelled {
                            slot.failed.store(true, Ordering::SeqCst);
                        }
                    }
                    Err(message)
                }
            }
        };
        guard.armed = false;
        result
    }

    /// Calls one tool of a configured server, starting it lazily.
    ///
    /// # Errors
    ///
    /// Returns a readable failure when the configuration is unusable, the
    /// server is unknown, cannot start, is cancelled, or does not answer.
    pub async fn call(
        &self,
        request_id: u64,
        server: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<McpToolResult, String> {
        self.ready()?;
        if tool.is_empty() || tool.len() > 256 || tool.contains('\0') {
            return Err("the Computer MCP tool name is not usable".to_owned());
        }
        if !arguments.is_object() {
            return Err("Computer MCP tool arguments must be a JSON object".to_owned());
        }
        let encoded = serde_json::to_vec(&arguments)
            .map_err(|_| "the Computer MCP tool arguments cannot be encoded".to_owned())?;
        if encoded.len() > 1024 * 1024 {
            return Err("the Computer MCP tool arguments are larger than 1 MiB".to_owned());
        }
        let slot = self.slot(server)?;
        if slot.retired.load(Ordering::SeqCst) {
            return Err(format!(
                "the Computer MCP server {server:?} is no longer configured"
            ));
        }
        let token = self.begin_request(request_id)?;
        let mut guard = CallGuard {
            host: self,
            request_id: Some(request_id),
            slot: Arc::clone(&slot),
            armed: false,
        };
        #[cfg(test)]
        self.inner.test_hooks.wait_after_begin(request_id).await;
        if token.is_cancelled() {
            return Err("the MCP call was cancelled".to_owned());
        }
        #[cfg(test)]
        self.inner.test_hooks.notify_call_waiting(request_id);
        let result = {
            let mut state = {
                let lock = slot.runtime.lock();
                tokio::pin!(lock);
                tokio::select! {
                    biased;
                    _ = wait_stopped(Some(&token), &self.inner.shutdown_token) => {
                        return Err(stop_message(Some(&token), &self.inner.shutdown_token));
                    }
                    state = &mut lock => state,
                }
            };
            self.ready()?;
            if token.is_cancelled() || self.inner.shutdown_token.is_cancelled() {
                return Err("the MCP call was cancelled".to_owned());
            }
            guard.armed = true;
            if let Err(error) = self
                .ensure_running(server, &slot, &mut state, Some(&token))
                .await
            {
                drop(state);
                guard.armed = false;
                return Err(error);
            }
            let outcome = match &mut *state {
                RuntimeState::Running(running) => {
                    let params = json!({"name": tool, "arguments": arguments});
                    let outcome = rpc_call(
                        running,
                        params,
                        Some(&token),
                        &self.inner.shutdown_token,
                        self.inner.cancel_grace,
                        #[cfg(test)]
                        &self.inner.test_hooks,
                    )
                    .await;
                    if outcome.is_ok() {
                        running.last_used = Instant::now();
                    }
                    outcome
                }
                RuntimeState::Idle => Err(RpcFailure::Transport(
                    "the MCP server did not start".to_owned(),
                )),
            };
            match outcome {
                Ok(result) => {
                    guard.armed = false;
                    match parse_call_result(&slot.config, &result).await {
                        Ok(parsed) => {
                            // A successful call proves the server healthy
                            // again after an earlier kept timeout.
                            slot.failed.store(false, Ordering::SeqCst);
                            Ok(parsed)
                        }
                        Err(error) => Err(error),
                    }
                }
                Err(failure) => {
                    guard.armed = false;
                    let kills = failure.kills_server();
                    let cancelled = matches!(&failure, RpcFailure::Cancelled { .. });
                    let timed_out = matches!(&failure, RpcFailure::Timeout { .. });
                    let tail = stderr_tail_after_drain(&state).await;
                    let message =
                        attach_stderr(&slot.config, failure.into_message(), tail.as_deref());
                    if kills {
                        stop_running(&self.inner, &slot, state).await;
                        if !cancelled {
                            slot.failed.store(true, Ordering::SeqCst);
                        }
                    } else if timed_out {
                        slot.failed.store(true, Ordering::SeqCst);
                    }
                    Err(message)
                }
            }
        };
        guard.armed = false;
        drop(guard);
        result
    }

    /// Stops servers whose idle window has elapsed.
    pub async fn reap_idle(&self, now: Instant) {
        for slot in self.slot_snapshot() {
            let Ok(state) = slot.runtime.try_lock() else {
                continue;
            };
            let idle = match &*state {
                RuntimeState::Running(running) if running.last_used > now => false,
                RuntimeState::Running(running) => {
                    now.saturating_duration_since(running.last_used) >= running.idle_timeout
                }
                RuntimeState::Idle => false,
            };
            if idle {
                stop_running(&self.inner, &slot, state).await;
            }
        }
    }

    /// Spawns the background idle reaper.
    #[must_use]
    pub fn spawn_reaper(&self) -> tokio::task::JoinHandle<()> {
        let host = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(REAP_INTERVAL);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await;
            loop {
                tick.tick().await;
                if host.inner.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                host.reap_idle(Instant::now()).await;
            }
        })
    }

    /// Stops every running server and refuses new requests.
    pub async fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::SeqCst);
        self.inner.shutdown_token.cancel();
        let tokens: Vec<Arc<CancelToken>> = self
            .inner
            .requests
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .active
            .values()
            .cloned()
            .collect();
        for token in tokens {
            token.cancel();
        }
        for slot in self.slot_snapshot() {
            let state = slot.runtime.lock().await;
            if matches!(&*state, RuntimeState::Running(_)) {
                stop_running(&self.inner, &slot, state).await;
            }
        }
        let controls: Vec<Arc<ProcessControl>> = self
            .inner
            .controls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .drain()
            .map(|(_, control)| control)
            .collect();
        for control in controls {
            control.kill_sync();
        }
    }

    fn ready(&self) -> Result<(), String> {
        if let Some(error) = self.config_error() {
            let detail = format!("this Computer's mcp.json is not usable: {error}");
            return Err(if detail.len() > MAX_RESULT_TEXT_BYTES {
                MCP_CONFIG_ERROR_OMITTED.to_owned()
            } else {
                detail
            });
        }
        if self.inner.shutdown.load(Ordering::SeqCst) {
            return Err("this Computer is shutting down".to_owned());
        }
        Ok(())
    }

    fn slot(&self, server: &str) -> Result<Arc<ServerSlot>, String> {
        self.inner
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .slots
            .get(server)
            .cloned()
            .ok_or_else(|| format!("this Computer has no MCP server named {server:?}"))
    }

    fn begin_request(&self, request_id: u64) -> Result<Arc<CancelToken>, String> {
        // One lock covers the early-cancel check and the active registration:
        // `cancel` either sees this request here or leaves an early mark this
        // same critical section consumes. No interleaving can lose a cancel.
        let mut requests = self
            .inner
            .requests
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let early = requests
            .early
            .iter()
            .position(|id| *id == request_id)
            .map(|index| requests.early.remove(index))
            .is_some();
        #[cfg(test)]
        self.inner.test_hooks.wait_begin_request(request_id);
        let token = Arc::new(CancelToken::for_request(request_id));
        if early {
            token.cancel();
        }
        requests.active.insert(request_id, Arc::clone(&token));
        Ok(token)
    }

    /// Ensures the server is running. Returns `true` when this call spawned
    /// and handshook a fresh process, `false` when an existing process was
    /// reused (so tool discovery on it starts with a fresh startup budget).
    async fn ensure_running(
        &self,
        server: &str,
        slot: &Arc<ServerSlot>,
        state: &mut RuntimeState,
        cancel: Option<&CancelToken>,
    ) -> Result<bool, String> {
        self.ready()?;
        if slot.retired.load(Ordering::SeqCst) {
            return Err(format!(
                "the Computer MCP server {server:?} is no longer configured"
            ));
        }
        if stopped(cancel, &self.inner.shutdown_token) {
            return Err("the MCP call was cancelled".to_owned());
        }
        // A server that exited while idle must be restarted; otherwise a kept
        // `Running` slot would send requests into a closed pipe. `try_wait`
        // reaps the leader, so its old process-group id can already belong to
        // an unrelated process: forget that handle without signalling it.
        let exited = match &mut *state {
            RuntimeState::Running(running) => {
                matches!(running.child.try_wait(), Ok(Some(_)))
            }
            RuntimeState::Idle => false,
        };
        if exited {
            if let RuntimeState::Running(stale) = std::mem::replace(state, RuntimeState::Idle) {
                forget_exited_server(&self.inner, slot, *stale);
            }
        } else if let RuntimeState::Running(_) = state {
            let dirty = slot
                .control
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_ref()
                .is_none_or(|control| control.dirty.load(Ordering::SeqCst));
            if dirty {
                let stale = std::mem::replace(state, RuntimeState::Idle);
                if let RuntimeState::Running(running) = stale {
                    stop_server(&self.inner, slot, None, *running).await;
                }
            } else {
                return Ok(false);
            }
        }
        let (mut running, control) =
            match spawn_process(&slot.config, &self.inner.directory, &self.inner.default_cwd).await
            {
                Ok(spawned) => spawned,
                Err(error) => {
                    slot.running.store(false, Ordering::SeqCst);
                    slot.failed.store(true, Ordering::SeqCst);
                    *slot.tools.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    slot.tool_count.store(u32::MAX, Ordering::SeqCst);
                    return Err(redact_failure(&slot.config, error));
                }
            };
        self.inner
            .controls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(slot.id, Arc::clone(&control));
        *slot
            .control
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(control.clone());
        // Shutdown can race the spawn: it sets the flag and cancels every
        // active request before taking this slot's lock, which this task
        // still holds. Check both here so a server never outlives the start
        // that spawned it.
        let retired = slot.retired.load(Ordering::SeqCst);
        if self.inner.shutdown.load(Ordering::SeqCst)
            || retired
            || stopped(cancel, &self.inner.shutdown_token)
        {
            let shutdown = self.inner.shutdown.load(Ordering::SeqCst);
            abort_started(&self.inner, slot, &control, running).await;
            return Err(if shutdown {
                "this Computer is shutting down".to_owned()
            } else if retired {
                format!("the Computer MCP server {server:?} is no longer configured")
            } else {
                "the MCP call was cancelled".to_owned()
            });
        }
        if let Err(error) = handshake(
            &mut running,
            cancel,
            &self.inner.shutdown_token,
            #[cfg(test)]
            &self.inner.test_hooks,
        )
        .await
        {
            // Let the stderr drain task catch up with what the server wrote
            // before reporting the failure.
            tokio::time::sleep(Duration::from_millis(15)).await;
            let tail = running
                .stderr
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone();
            abort_started(&self.inner, slot, &control, running).await;
            if !matches!(&error, RpcFailure::Cancelled { .. }) {
                slot.failed.store(true, Ordering::SeqCst);
                *slot.tools.lock().unwrap_or_else(|e| e.into_inner()) = None;
                slot.tool_count.store(u32::MAX, Ordering::SeqCst);
            }
            let message = attach_stderr(
                &slot.config,
                error.into_message(),
                (!tail.trim().is_empty()).then_some(tail.as_str()),
            );
            return Err(message);
        }
        // The handshake may have completed while shutdown or a cancel was
        // racing it; do not publish a Running server in that case.
        let retired = slot.retired.load(Ordering::SeqCst);
        if self.inner.shutdown.load(Ordering::SeqCst)
            || retired
            || stopped(cancel, &self.inner.shutdown_token)
        {
            let shutdown = self.inner.shutdown.load(Ordering::SeqCst);
            abort_started(&self.inner, slot, &control, running).await;
            return Err(if shutdown {
                "this Computer is shutting down".to_owned()
            } else if retired {
                format!("the Computer MCP server {server:?} is no longer configured")
            } else {
                "the MCP call was cancelled".to_owned()
            });
        }
        *state = RuntimeState::Running(Box::new(running));
        slot.running.store(true, Ordering::SeqCst);
        slot.failed.store(false, Ordering::SeqCst);
        Ok(true)
    }
}

/// Kills a server whose start was abandoned before it became `Running`.
async fn abort_started(
    inner: &HostInner,
    slot: &Arc<ServerSlot>,
    control: &Arc<ProcessControl>,
    mut running: RunningServer,
) {
    control.kill_sync();
    let _ = running.child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), running.child.wait()).await;
    inner
        .controls
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&slot.id);
    *slot
        .control
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = None;
    slot.running.store(false, Ordering::SeqCst);
}

/// Kills a server whose request future was dropped before it finished.
struct CallGuard<'a> {
    host: &'a McpHost,
    request_id: Option<u64>,
    slot: Arc<ServerSlot>,
    armed: bool,
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        if let Some(request_id) = self.request_id {
            self.host
                .inner
                .requests
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .active
                .remove(&request_id);
        }
        if self.armed {
            let control = self
                .slot
                .control
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone();
            if let Some(control) = control {
                control.kill_sync();
            }
        }
    }
}

/// Stops one running server while its runtime lock is held.
async fn stop_running(
    inner: &HostInner,
    slot: &Arc<ServerSlot>,
    mut state: tokio::sync::MutexGuard<'_, RuntimeState>,
) {
    let previous = std::mem::replace(&mut *state, RuntimeState::Idle);
    if let RuntimeState::Running(running) = previous {
        stop_server(inner, slot, None, *running).await;
    }
    slot.running.store(false, Ordering::SeqCst);
}

/// Stops one running server's process group.
///
/// `control` carries a control handle the caller already took out of the
/// host's table (a retiring slot does that before killing the group); `None`
/// takes the slot's own entry.
async fn stop_server(
    inner: &HostInner,
    slot: &Arc<ServerSlot>,
    control: Option<Arc<ProcessControl>>,
    mut running: RunningServer,
) {
    let control = control.or_else(|| {
        inner
            .controls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&slot.id)
    });
    // Reaped leaders never get signalled: their process-group id may have
    // been reused. A live leader keeps its group until this process reaps it.
    let exited = matches!(running.child.try_wait(), Ok(Some(_)));
    if let Some(control) = control {
        if exited {
            control.forget_sync();
        } else {
            control.kill_sync();
        }
    }
    if !exited {
        let _ = running.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), running.child.wait()).await;
    }
    *slot
        .control
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = None;
}

/// Drops an already-reaped server without signalling its old process group.
fn forget_exited_server(inner: &HostInner, slot: &Arc<ServerSlot>, running: RunningServer) {
    let control = inner
        .controls
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&slot.id);
    if let Some(control) = control {
        control.forget_sync();
    }
    drop(running);
    *slot
        .control
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = None;
    slot.running.store(false, Ordering::SeqCst);
}

/// Retires one slot a configuration replacement removed or changed.
///
/// The process group is killed synchronously first, so an in-flight call that
/// holds the slot's runtime lock cannot keep the old server alive while this
/// replacement returns. An idle or settled slot is then stopped and reaped in
/// place; a busy slot's own failure path reaps its child and drops the
/// control handle.
async fn retire_slot(inner: &HostInner, slot: &Arc<ServerSlot>) {
    slot.retired.store(true, Ordering::SeqCst);
    let control = inner
        .controls
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&slot.id);
    if let Some(control) = &control {
        control.kill_sync();
    }
    if let Ok(mut state) = slot.runtime.try_lock() {
        let previous = std::mem::replace(&mut *state, RuntimeState::Idle);
        if let RuntimeState::Running(running) = previous {
            stop_server(inner, slot, control, *running).await;
        } else {
            slot.running.store(false, Ordering::SeqCst);
        }
        *slot
            .control
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    } else {
        // An in-flight call holds the runtime lock. Its process group is
        // already killed above; the call's own guard reaps the child.
        slot.running.store(false, Ordering::SeqCst);
    }
    *slot.tools.lock().unwrap_or_else(|error| error.into_inner()) = None;
    slot.tool_count.store(u32::MAX, Ordering::SeqCst);
    slot.failed.store(false, Ordering::SeqCst);
}
