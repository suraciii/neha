//! Fixtures the integration tests need from inside the daemon.
//!
//! A test builds a pairing by hand, answers one channel frame, or serves one
//! WebSocket the way the daemon does. Everything here stays behind the
//! `test-support` feature so a production build compiles none of it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::resident::{RuntimeKey, Runtimes, folder_for as resident_folder_for};
use crate::{DeviceFrame, HostFrame, LocalRuntime};

use super::Config;
use super::channel;
use super::screen;

/// The daemon's end of one channel, so a fixture can name it.
pub type TestSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Builds the saved pairing the daemon fixtures pair with.
pub fn config(workspace: PathBuf) -> Config {
    Config {
        space_key: "http://127.0.0.1:7337".to_owned(),
        space_url: "http://127.0.0.1:7337".to_owned(),
        computer: "01890a5d-ac96-774b-bcce-b302099a8057".to_owned(),
        token: "machine-token".to_owned(),
        workspace,
        max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
        trust_space_builds: false,
        direct: None,
        bridge: None,
        max_background_processes_pinned: false,
    }
}

/// The runtime cache, wrapped so a fixture can name it.
pub struct TestRuntimes(Runtimes);

/// Builds an empty runtime cache.
pub fn empty_runtimes() -> TestRuntimes {
    TestRuntimes(Arc::new(Mutex::new(HashMap::new())))
}

/// Builds a runtime cache holding one opened runtime for one Bot.
pub fn runtimes_with(bot: &str, runtime: LocalRuntime) -> TestRuntimes {
    let workspace = runtime
        .workspace()
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .to_path_buf();
    let key = RuntimeKey {
        bot: bot.to_owned(),
        workspace,
        bot_folder: bot.to_owned(),
    };
    TestRuntimes(Arc::new(Mutex::new(HashMap::from([(
        key,
        Arc::new(runtime),
    )]))))
}

/// Whether the cache holds no runtime.
pub fn runtimes_is_empty(runtimes: &TestRuntimes) -> bool {
    runtimes.0.lock().unwrap().is_empty()
}

/// The worker's view of who controls a screen, for a fixture that stands in
/// for the Space's `ControlMode` frame.
pub struct TestControls(screen::Controls);

impl Default for TestControls {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(screen::ControlState::default())))
    }
}

/// Builds an empty control state.
pub fn controls() -> TestControls {
    TestControls::default()
}

/// Records that one session holds one Bot's screen.
pub fn control(controls: &TestControls, session: &str, bot: &str) {
    if let Ok(mut state) = controls.0.lock() {
        state.set(session, bot, true, true, 0);
    }
}

/// Records that one Bot's screen is held for its User, with no connected
/// session: the reconnect grace.
pub fn control_held(controls: &TestControls, session: &str, bot: &str) {
    if let Ok(mut state) = controls.0.lock() {
        state.set(session, bot, false, true, 0);
    }
}

/// Records that one Bot's screen is free again.
pub fn control_released(controls: &TestControls, session: &str, bot: &str) {
    if let Ok(mut state) = controls.0.lock() {
        state.set(session, bot, false, false, 0);
    }
}

/// Records the screen generation the Space's last control notice stated.
pub fn control_generation(controls: &TestControls, bot: &str, generation: u64) {
    if let Ok(mut state) = controls.0.lock() {
        state.generations.insert(bot.to_owned(), generation);
    }
}

/// Whether the worker's view holds one Bot's screen, or will reconnect to it
/// inside the grace.
pub fn control_is_held(controls: &TestControls, bot: &str) -> bool {
    controls
        .0
        .lock()
        .map(|state| state.is_held(bot))
        .unwrap_or(false)
}

/// Answers one frame from the Space.
///
/// A fixture runs no screen, so a Bot's commands carry no display.
pub async fn execute_frame(
    config: &Config,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    runtimes: &TestRuntimes,
    current: &Mutex<Option<Arc<LocalRuntime>>>,
    frame: HostFrame,
) -> DeviceFrame {
    run_frame(
        config,
        hidden,
        denied,
        runtimes,
        current,
        &TestControls::default(),
        false,
        frame,
    )
    .await
}

/// Answers one frame as a worker's channel would.
pub async fn execute_worker_frame(
    config: &Config,
    runtimes: &TestRuntimes,
    current: &Mutex<Option<Arc<LocalRuntime>>>,
    frame: HostFrame,
) -> DeviceFrame {
    run_frame(
        config,
        &[],
        &[],
        runtimes,
        current,
        &TestControls::default(),
        true,
        frame,
    )
    .await
}

/// Answers one frame as a worker whose screen one session holds.
pub async fn execute_worker_frame_controlled(
    config: &Config,
    runtimes: &TestRuntimes,
    current: &Mutex<Option<Arc<LocalRuntime>>>,
    controls: &TestControls,
    frame: HostFrame,
) -> DeviceFrame {
    run_frame(config, &[], &[], runtimes, current, controls, true, frame).await
}

/// Answers one frame against one screen and one control state.
#[allow(clippy::too_many_arguments)]
async fn run_frame(
    config: &Config,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    runtimes: &TestRuntimes,
    current: &Mutex<Option<Arc<LocalRuntime>>>,
    controls: &TestControls,
    worker: bool,
    frame: HostFrame,
) -> DeviceFrame {
    let active_workspace = Arc::new(std::sync::RwLock::new(config.workspace.clone()));
    let workspace_history = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let desktops = Arc::new(crate::Desktops::new(
        config.workspace.clone(),
        crate::DesktopSettings::from_environment(),
    ));
    let screens = Arc::new(Mutex::new(HashMap::new()));
    let activities = Arc::new(Mutex::new(HashMap::new()));
    let desktop_starts = Arc::new(tokio::sync::Mutex::new(()));
    let draining = Arc::new(Mutex::new(Vec::new()));
    let context = channel::FrameContext {
        config,
        hidden,
        denied,
        runtimes: &runtimes.0,
        active_workspace: &active_workspace,
        workspace_history: &workspace_history,
        current,
        desktops: &desktops,
        local_apps: &crate::screen_backend::LocalApps::default(),
        screens: &screens,
        controls: &controls.0,
        activities: &activities,
        desktop_starts: &desktop_starts,
        draining: &draining,
        stop: None,
        worker,
    };
    channel::execute_frame(context, frame).await
}

/// Serves one connected channel until it ends or fails.
pub async fn serve_channel(
    config: &Config,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    socket: TestSocket,
    runtimes: TestRuntimes,
    processes: std::sync::Arc<crate::ProcessManager>,
) -> anyhow::Result<()> {
    serve_channel_with_timings(
        config,
        hidden,
        denied,
        socket,
        runtimes,
        processes,
        channel::ChannelTimings::default(),
    )
    .await
}

/// Serves one connected channel with explicit channel timeouts.
pub async fn serve_channel_with_timings(
    config: &Config,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    socket: TestSocket,
    runtimes: TestRuntimes,
    processes: std::sync::Arc<crate::ProcessManager>,
    timings: channel::ChannelTimings,
) -> anyhow::Result<()> {
    let mcp = std::sync::Arc::new(neha_computer::local::mcp::McpHost::from_config(
        std::path::PathBuf::new(),
        neha_computer::local::mcp::McpConfig::default(),
    ));
    channel::serve_channel(channel::ChannelDeps {
        config,
        hidden,
        denied,
        worker: false,
        socket,
        runtimes: runtimes.0,
        processes,
        local_apps: Arc::default(),
        local_control: false,
        stop: tokio::sync::watch::channel(false).0,
        machine: None,
        screen_input: None,
        desktops_override: None,
        mcp,
        active_workspace: Arc::new(std::sync::RwLock::new(config.workspace.clone())),
        workspace_history: Arc::new(Mutex::new(std::collections::HashSet::new())),
        workspace_store: None,
        work: Arc::new(super::work::WorkTracker::default()),
        space_channel_version: Some(crate::CHANNEL_VERSION),
        timings,
        computer_home: None,
        desktop_managed: false,
        desktop_inbound: None,
        desktop_power: super::DesktopPowerCell::default(),
    })
    .await
}

/// Returns a Bot's folder, refusing a name that is not an identifier.
pub fn folder_for(workspace: &Path, bot: &str) -> Result<PathBuf, String> {
    resident_folder_for(workspace, bot, None)
}

/// Answers a Write that succeeded.
pub fn write_receipt(id: u64, path: &str, bytes: usize) -> DeviceFrame {
    channel::write_receipt(id, path, bytes)
}

/// Encodes File bytes for a frame.
pub fn encode_bytes(bytes: &[u8]) -> String {
    channel::encode_bytes(bytes)
}

/// Decodes File bytes from a frame.
pub fn decode_bytes(text: &str) -> Result<Vec<u8>, String> {
    channel::decode_bytes(text)
}

/// Returns whether a channel error means the saved pairing was refused.
pub fn refused_credential(error: &anyhow::Error) -> bool {
    channel::refused_credential(error)
}

/// Returns whether a proxy refused the channel's Host.
pub fn refused_by_proxy(error: &anyhow::Error) -> bool {
    channel::refused_by_proxy(error)
}

/// The command-socket URL the channel talks to.
pub fn socket_url(space_url: &str) -> anyhow::Result<String> {
    channel::socket_url(space_url)
}
