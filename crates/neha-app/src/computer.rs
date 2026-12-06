//! The machine side of a Local Computer: pairing and the channel daemon.
//!
//! `neha computer pair` exchanges the one-use ticket `neha serve` wrote for a
//! credential, and saves it in the configuration directory. `neha computer run`
//! then serves the Space over one outgoing WebSocket; the Space never connects
//! to this machine.
//!
//! The daemon listens on no port and runs each action with the machine user's
//! rights, fenced by bubblewrap: a Bot reads what that user reads and writes
//! only its own folder. A Bot its owner gave full access instead runs without a
//! sandbox at all, and the daemon opens its folder without the fence's scan or
//! probe. Reading and running are separate tasks, so a Space that goes away is
//! noticed at once and the shell it asked for is killed instead of running on
//! unattended.

mod channel;
mod pairing;
mod screen;

pub(crate) use channel::http_status;
use channel::{refused_by_proxy, refused_credential};
pub use pairing::pair;
use pairing::{
    Config, config_directory, denied_paths, hidden_roots, normalized_worker_url, refuse_workspace,
};
pub(crate) use pairing::{
    cli_session_name, credential_path, display_pairing_code, migrate_legacy_credential,
    normalized_any_space_url,
};

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result};
use neha_computer::LocalRuntime;
#[cfg(feature = "test-support")]
pub(crate) use neha_computer::resident::{RuntimeKey, folder_for};
pub(crate) use neha_computer::resident::{Runtimes, bot_runtime};
use rand::RngExt as _;

use crate::signals;
use neha_space::diagnostics::scrub_error;

/// How long the daemon waits before it reconnects to its Space.
/// The first retry delay after a channel that never acknowledged.
const RECONNECT_MIN: Duration = Duration::from_secs(1);

/// The longest retry delay; a Space that stays away is retried at this pace.
const RECONNECT_MAX: Duration = Duration::from_secs(60);

/// Returns this attempt's base delay and the next backoff state.
fn next_reconnect_delay(
    worker: bool,
    consecutive_failures: u32,
    current: Duration,
) -> (Duration, Duration) {
    if worker && consecutive_failures <= 20 {
        let next = if consecutive_failures == 20 {
            (current * 2).min(RECONNECT_MAX)
        } else {
            current
        };
        return (RECONNECT_MIN, next);
    }
    (current, (current * 2).min(RECONNECT_MAX))
}

/// Starts the daemon with the saved pairing.
pub async fn run(workspace: Option<PathBuf>) -> Result<()> {
    // A session credential left in the working directory by the old resolver
    // is a secret a Bot could read; refuse to serve when it cannot be cleaned.
    migrate_legacy_credential()?;
    let mut config = Config::load()?;
    // Check the exact pairing we will serve, including on driver-install
    // restarts. A desktop-side check could race a change to the saved file.
    if let Some(expected) = std::env::var_os("NEHA_DESKTOP_SPACE_URL")
        && expected != std::ffi::OsStr::new(&config.space_url)
    {
        anyhow::bail!("the Local Computer pairing belongs to another Space");
    }
    // The saved origin is printed and sent; canonicalize and validate it
    // before either, so a stale file cannot put credentials or a query in a
    // terminal or in the Host header.
    config.space_url = normalized_any_space_url(&config.space_url)
        .context("the saved Space URL is not usable; run `neha computer pair` again")?;
    if let Some(workspace) = workspace {
        std::fs::create_dir_all(&workspace)
            .with_context(|| format!("cannot create {}", workspace.display()))?;
        config.workspace = std::fs::canonicalize(&workspace)
            .with_context(|| format!("cannot resolve {}", workspace.display()))?;
    }
    refuse_workspace(&config_directory()?, &config.workspace)?;
    println!(
        "Computer {} is running for {}.",
        config.computer, config.space_url
    );
    println!("Workspace root: {}", config.workspace.display());
    println!("Press Ctrl-C to stop.");
    serve(config, false).await
}

/// Runs this container as one Hosted Computer's worker.
///
/// The container is the sandbox. The worker takes its identity, token, Space
/// origin, and Workspace mount from the container environment, serves the
/// Computer channel, and starts no nested bubblewrap.
pub async fn worker() -> Result<()> {
    let config = Config::from_worker_env()?;
    println!("Hosted Computer worker {} is starting.", config.computer);
    println!("Workspace root: {}", config.workspace.display());
    serve(config, true).await
}

/// Serves one Space until Ctrl-C, reconnecting after every failure.
async fn serve(config: Config, worker: bool) -> Result<()> {
    // Refuse a saved Space URL this build cannot serve before opening
    // anything: a Local Computer keeps the origin it paired with (loopback or
    // a remote https Space); a worker must reach the public origin its
    // Supervisor injected.
    if worker {
        normalized_worker_url(&config.space_url).context("the worker Space URL is not usable")?;
    } else {
        normalized_any_space_url(&config.space_url).context("the saved Space URL is not usable")?;
    }
    // A saved pairing from before the default moved may still name a workspace
    // inside the configuration directory; serving it would hand that directory
    // to the Bot through its own write root.
    if !worker {
        refuse_workspace(&config_directory()?, &config.workspace)?;
    }
    // A Local Computer hides its configuration directory from the file tools
    // and the sandbox. A worker container holds no Space or host secrets: its
    // whole persistent mount is the Computer's Workspace.
    let hidden = if worker { Vec::new() } else { hidden_roots()? };
    let denied = if worker { Vec::new() } else { denied_paths()? };
    // A machine that cannot fence a command never serves as a Computer. The
    // worker container is the fence, so it has nothing to probe.
    if !worker {
        fence(&hidden)?;
    }
    let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
    // One signal future spans the whole reconnect loop: a stop delivered while
    // a channel is closing must not be lost in the gap between two selects.
    let mut shutdown = signals::Stop::install().context("cannot listen for a stop signal")?;
    let mut wait = std::pin::pin!(wait_for_stop(&mut shutdown, worker));
    let mut retry = RECONNECT_MIN;
    let mut consecutive_failures = 0_u32;
    loop {
        let acknowledged = Arc::new(AtomicBool::new(false));
        let (channel_stop, _) = tokio::sync::watch::channel(false);
        let mut serving = std::pin::pin!(channel::connect_and_serve(
            &config,
            &hidden,
            &denied,
            worker,
            Arc::clone(&runtimes),
            &acknowledged,
            channel_stop.clone(),
        ));
        let served = tokio::select! {
            reason = &mut wait => {
                stop(reason);
                // The connect future may already have started DNS on Tokio's
                // blocking pool. Always join its ordinary cancellation path
                // before the runtime shuts down; dropping it here used to
                // detach channel cleanup from the process lifetime.
                channel_stop.send_replace(true);
                let _ = serving.await;
                return Ok(());
            }
            served = &mut serving => served,
        };
        let served = match served {
            Ok(()) => None,
            Err(error) => {
                if worker && error.downcast_ref::<channel::ChannelPanic>().is_some() {
                    tracing::error!(
                        target: "neha::computer",
                        event = "computer.connect.failed",
                        reason = "channel_panic",
                        error_kind = "channel_panic",
                        retry_ms = 0,
                        "the Worker channel panicked; exiting for the Supervisor"
                    );
                    return Err(error);
                }
                // A Space that rejected this machine's credential will keep
                // rejecting it until the machine pairs again; retrying forever
                // would hide that from the User.
                if refused_credential(&error) {
                    tracing::error!(
                        target: "neha::computer",
                        event = "computer.connect.failed",
                        reason = if refused_by_proxy(&error) { "proxy" } else { "credential" },
                        error_kind = if refused_by_proxy(&error) { "proxy" } else { "credential" },
                        "the Local Computer's pairing was refused and will not be retried"
                    );
                    return Err(error);
                }
                Some(error)
            }
        };
        if acknowledged.load(Ordering::Relaxed) {
            consecutive_failures = 0;
            retry = RECONNECT_MIN;
        } else {
            consecutive_failures = consecutive_failures.saturating_add(1);
        }
        let (base, next_retry) = next_reconnect_delay(worker, consecutive_failures, retry);
        if let Some(error) = served {
            tracing::warn!(
                target: "neha::computer",
                event = "computer.connect.failed",
                error_message = scrub_error(&format!("{error:#}")).as_str(),
                retry_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX),
                "the Local Computer lost its channel and will reconnect"
            );
        }
        let delay = base + Duration::from_millis(rand::rng().random_range(0..250));
        tokio::select! {
            reason = &mut wait => {
                stop(reason);
                return Ok(());
            }
            () = tokio::time::sleep(delay) => {}
        }
        retry = next_retry;
    }
}

async fn wait_for_stop(
    shutdown: &mut signals::Stop,
    worker: bool,
) -> std::io::Result<signals::StopReason> {
    if worker
        || std::env::var_os("NEHA_DESKTOP_STOP_ON_EOF").as_deref()
            != Some(std::ffi::OsStr::new("1"))
    {
        return shutdown.wait().await;
    }
    // A dedicated blocking read can outlive an OS signal. Keeping it off
    // Tokio's blocking pool lets the process exit even if stdin stays open.
    let (closed, owner) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        let _ = closed.send(());
    });
    tokio::select! {
        reason = shutdown.wait() => reason,
        _ = owner => Ok(signals::StopReason::Desktop),
    }
}

/// Records why the daemon's stop future resolved.
fn stop(reason: std::io::Result<signals::StopReason>) {
    match reason {
        Ok(reason) => tracing::info!(
            target: "neha::computer",
            event = "computer.stop",
            reason = %reason,
            "the Local Computer is stopping"
        ),
        Err(error) => tracing::warn!(
            target: "neha::computer",
            event = "computer.stop",
            error_message = scrub_error(&error.to_string()).as_str(),
            "the Local Computer cannot listen for a stop signal"
        ),
    }
}

/// Probes the platform fence with the configuration roots it will protect.
#[cfg(any(windows, target_os = "macos"))]
fn fence(hidden: &[PathBuf]) -> Result<()> {
    LocalRuntime::probe_sandbox_with_hidden(hidden)
        .context("this machine cannot fence Bot commands")?;
    Ok(())
}

/// Refuses a machine whose commands bubblewrap cannot fence.
#[cfg(not(any(windows, target_os = "macos")))]
fn fence(_hidden: &[PathBuf]) -> Result<()> {
    LocalRuntime::probe_sandbox().context("this machine cannot fence Bot commands")?;

    Ok(())
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    //! Fixtures and accessors the integration tests need from inside the daemon.

    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use neha_computer::{DeviceFrame, HostFrame, LocalRuntime};

    use crate::client::Credential;

    use super::{
        RuntimeKey,
        pairing::{Config, FoundTicket, Ticket},
    };

    /// The daemon's end of one channel, so a fixture can name it.
    pub type TestSocket = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    /// One saved pairing, built by hand for a fixture.
    ///
    /// The fields stay private: a test builds one with [`config`] and reads it
    /// through the accessors, exactly as the daemon does.
    #[derive(Debug, PartialEq, Eq)]
    pub struct TestConfig(Config);

    impl TestConfig {
        /// The Space's base URL.
        pub fn space_url(&self) -> &str {
            &self.0.space_url
        }

        /// The Computer this machine is.
        pub fn computer(&self) -> &str {
            &self.0.computer
        }

        /// The token the Space admits this machine with.
        pub fn token(&self) -> &str {
            &self.0.token
        }

        /// The directory that holds one folder per Bot.
        pub fn workspace(&self) -> &Path {
            &self.0.workspace
        }

        /// Saves this pairing at one path, readable only by this machine user.
        pub fn save_to(&self, path: &Path) -> anyhow::Result<()> {
            self.0.save_to(path)
        }
    }

    /// Builds the saved pairing the daemon fixtures pair with.
    pub fn config(workspace: PathBuf) -> TestConfig {
        TestConfig(Config {
            space_url: "http://127.0.0.1:7337".to_owned(),
            computer: "01890a5d-ac96-774b-bcce-b302099a8057".to_owned(),
            token: "machine-token".to_owned(),
            workspace,
        })
    }

    /// Loads the pairing saved at one path.
    pub fn load_config(path: &Path) -> anyhow::Result<TestConfig> {
        Config::load_from(path).map(TestConfig)
    }

    /// The runtime cache, wrapped so a fixture can name it.
    pub struct TestRuntimes(super::Runtimes);

    /// Builds an empty runtime cache.
    pub fn empty_runtimes() -> TestRuntimes {
        TestRuntimes(Arc::new(Mutex::new(HashMap::new())))
    }

    /// Builds a runtime cache holding one opened runtime for one Bot.
    pub fn runtimes_with(bot: &str, full_access: bool, runtime: LocalRuntime) -> TestRuntimes {
        let key = RuntimeKey {
            bot: bot.to_owned(),
            full_access,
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

    /// How many runtimes the cache holds.
    pub fn runtimes_len(runtimes: &TestRuntimes) -> usize {
        runtimes.0.lock().unwrap().len()
    }

    /// Whether every cached runtime is a full-access base.
    pub fn runtimes_all_full_access(runtimes: &TestRuntimes) -> bool {
        runtimes.0.lock().unwrap().keys().all(|key| key.full_access)
    }

    /// The worker's view of who controls a screen, for a fixture that stands
    /// in for the Space's `ControlMode` frame.
    pub struct TestControls(super::screen::Controls);

    impl Default for TestControls {
        fn default() -> Self {
            Self(Arc::new(Mutex::new(super::screen::ControlState::default())))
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

    /// Whether the worker's view holds one Bot's screen, or will reconnect to
    /// it inside the grace.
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
        config: &TestConfig,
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
        config: &TestConfig,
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
        config: &TestConfig,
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
        config: &TestConfig,
        hidden: &[PathBuf],
        denied: &[PathBuf],
        runtimes: &TestRuntimes,
        current: &Mutex<Option<Arc<LocalRuntime>>>,
        controls: &TestControls,
        worker: bool,
        frame: HostFrame,
    ) -> DeviceFrame {
        let desktops = Arc::new(neha_computer::Desktops::new(
            config.0.workspace.clone(),
            neha_computer::DesktopSettings::from_environment(),
        ));
        let screens = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let activities = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let draining = Arc::new(Mutex::new(Vec::new()));
        let context = super::channel::FrameContext {
            config: &config.0,
            hidden,
            denied,
            runtimes: &runtimes.0,
            current,
            desktops: &desktops,
            local_apps: &neha_computer::screen_backend::LocalApps::default(),
            screens: &screens,
            controls: &controls.0,
            activities: &activities,
            draining: &draining,
            stop: None,
            worker,
        };
        super::channel::execute_frame(context, frame).await
    }

    /// Serves one connected channel until it ends or fails.
    pub async fn serve_channel(
        config: &TestConfig,
        hidden: &[PathBuf],
        denied: &[PathBuf],
        socket: TestSocket,
        runtimes: TestRuntimes,
    ) -> anyhow::Result<()> {
        super::channel::serve_channel(
            &config.0,
            hidden,
            denied,
            false,
            socket,
            runtimes.0,
            Arc::default(),
            false,
            tokio::sync::watch::channel(false).0,
        )
        .await
    }

    /// Returns a Bot's folder, refusing a name that is not an identifier.
    pub fn folder_for(workspace: &Path, bot: &str) -> Result<PathBuf, String> {
        super::folder_for(workspace, bot)
    }

    /// Answers a Write that succeeded.
    pub fn write_receipt(id: u64, path: &str, bytes: usize) -> DeviceFrame {
        super::channel::write_receipt(id, path, bytes)
    }

    /// Encodes File bytes for a frame.
    pub fn encode_bytes(bytes: &[u8]) -> String {
        super::channel::encode_bytes(bytes)
    }

    /// Decodes File bytes from a frame.
    pub fn decode_bytes(text: &str) -> Result<Vec<u8>, String> {
        super::channel::decode_bytes(text)
    }

    /// Returns the configuration directory for known environment values.
    pub fn config_directory_from(
        neha_computer_home: Option<PathBuf>,
        xdg_config_home: Option<PathBuf>,
        user_home: Option<PathBuf>,
    ) -> anyhow::Result<PathBuf> {
        super::pairing::config_directory_from(neha_computer_home, xdg_config_home, user_home)
    }

    /// Returns the standard per-user configuration directory.
    pub fn standard_config_directory(
        xdg_config_home: Option<PathBuf>,
        user_home: Option<PathBuf>,
    ) -> Option<PathBuf> {
        super::pairing::standard_config_directory(xdg_config_home, user_home)
    }

    /// Returns the default workspace root under the user home.
    pub fn default_workspace_from(user_home: Option<PathBuf>) -> anyhow::Result<PathBuf> {
        super::pairing::default_workspace_from(user_home)
    }

    /// Refuses to work while a pairing from the old default exists.
    pub fn refuse_older_pairing_from(user_home: Option<&Path>) -> anyhow::Result<()> {
        super::pairing::refuse_older_pairing_from(user_home)
    }

    /// Refuses a Workspace and the configuration directory that contains each
    /// other.
    pub fn refuse_workspace(config_directory: &Path, workspace: &Path) -> anyhow::Result<()> {
        super::pairing::refuse_workspace(config_directory, workspace)
    }

    /// The parts of a ticket file a test inspects.
    #[derive(Debug)]
    pub struct TestTicket(Ticket);

    impl TestTicket {
        /// The one-use pairing secret.
        pub fn ticket(&self) -> &str {
            &self.0.ticket
        }

        /// The Space URL the ticket file names, when it names one.
        pub fn url(&self) -> Option<&str> {
            self.0.url.as_deref()
        }
    }

    /// Reads one ticket file.
    pub fn parse_ticket(text: &str) -> anyhow::Result<TestTicket> {
        super::pairing::parse_ticket(text).map(TestTicket)
    }

    /// A Space ticket found on disk, with the file it came from.
    #[derive(Debug)]
    pub struct TestFoundTicket(FoundTicket);

    impl TestFoundTicket {
        /// The file the ticket was read from.
        pub fn file(&self) -> &Path {
            &self.0.file
        }

        /// The ticket itself.
        pub fn ticket(&self) -> &str {
            &self.0.ticket.ticket
        }

        /// The Space URL the ticket file names, when it names one.
        pub fn url(&self) -> Option<&str> {
            self.0.ticket.url.as_deref()
        }
    }

    /// Returns every Space ticket under `<config>/spaces/<home-key>/`.
    pub fn found_tickets(standard_config: &Path) -> Vec<TestFoundTicket> {
        super::pairing::found_tickets(standard_config)
            .into_iter()
            .map(TestFoundTicket)
            .collect()
    }

    /// Chooses the one ticket to pair with, or refuses an ambiguous choice.
    pub fn choose_ticket(
        found: Vec<TestFoundTicket>,
        target: Option<&str>,
    ) -> anyhow::Result<Option<TestFoundTicket>> {
        super::pairing::choose_ticket(found.into_iter().map(|found| found.0).collect(), target)
            .map(|chosen| chosen.map(TestFoundTicket))
    }

    /// Returns the credential path for known environment values.
    pub fn credential_path_from(
        neha_credential: Option<PathBuf>,
        xdg_config_home: Option<PathBuf>,
        user_home: Option<PathBuf>,
        cwd: &Path,
    ) -> anyhow::Result<PathBuf> {
        super::pairing::credential_path_from(neha_credential, xdg_config_home, user_home, cwd)
    }

    /// Removes a session credential written by the old cwd-relative resolver.
    pub fn migrate_legacy_credential_for(
        cwd: &Path,
        neha_credential: Option<PathBuf>,
        xdg_config_home: Option<PathBuf>,
        user_home: Option<PathBuf>,
    ) -> anyhow::Result<()> {
        super::pairing::migrate_legacy_credential_for(
            cwd,
            neha_credential,
            xdg_config_home,
            user_home,
        )
    }

    /// Returns the path the old cwd-relative resolver wrote the credential at.
    pub fn legacy_relative_credential_path(
        cwd: &Path,
        neha_credential: Option<&Path>,
        xdg_config_home: Option<&Path>,
    ) -> Option<PathBuf> {
        super::pairing::legacy_relative_credential_path(cwd, neha_credential, xdg_config_home)
    }

    /// Returns the directories the sandbox hides from a Bot.
    pub fn hidden_roots_for(
        config_directory: PathBuf,
        standard_config: Option<PathBuf>,
        credential: &Path,
    ) -> anyhow::Result<Vec<PathBuf>> {
        super::pairing::hidden_roots_for(config_directory, standard_config, credential)
    }

    /// Returns the credential and pairing files a Bot must not read.
    pub fn denied_paths_from(
        config_path: Option<PathBuf>,
        credential_path: PathBuf,
        standard_config: Option<PathBuf>,
    ) -> Vec<PathBuf> {
        super::pairing::denied_paths_from(config_path, credential_path, standard_config)
    }

    /// The normalized Space URL a machine may pair with, or why it may not.
    pub fn normalized_space_url(url: &str) -> anyhow::Result<String> {
        super::pairing::normalized_space_url(url)
    }

    /// Returns a Space origin that may be reached over the network.
    pub fn normalized_any_space_url(url: &str) -> anyhow::Result<String> {
        super::pairing::normalized_any_space_url(url)
    }

    /// Returns whether an origin names the Space on this machine.
    pub fn is_loopback_space_url(origin: &str) -> bool {
        super::pairing::is_loopback_space_url(origin)
    }

    /// Returns the name this machine reports to a Space.
    pub fn machine_name() -> String {
        super::pairing::machine_name()
    }

    /// Returns the machine and terminal name a CLI Session shows.
    pub fn cli_session_name() -> String {
        super::pairing::cli_session_name()
    }

    /// Shows a pairing code the way a User types it.
    pub fn display_pairing_code(code: &str) -> String {
        super::pairing::display_pairing_code(code)
    }

    /// Returns whether a channel error means the saved pairing was refused.
    pub fn refused_credential(error: &anyhow::Error) -> bool {
        super::channel::refused_credential(error)
    }

    /// Returns whether a proxy refused the channel's Host.
    pub fn refused_by_proxy(error: &anyhow::Error) -> bool {
        super::channel::refused_by_proxy(error)
    }

    /// Waits for approval of one remote pairing, retrying transient polls.
    pub async fn wait_for_remote_approval(
        space_url: &str,
        started: &crate::client::StartedPairing,
        poll_secret: &str,
    ) -> anyhow::Result<String> {
        super::pairing::wait_for_remote_approval(space_url, started, poll_secret).await
    }

    /// The saved session's Space URL, when the session is usable for pairing.
    pub fn saved_session_origin(credential: Option<&Credential>) -> anyhow::Result<Option<String>> {
        super::pairing::saved_session_origin(credential)
    }

    /// Returns a saved session origin only when it is this machine's Space.
    pub fn local_session_origin(saved: Option<&str>) -> Option<String> {
        super::pairing::local_session_origin(saved)
    }

    /// Refuses a ticket that names another Space.
    pub fn check_ticket_space(ticket_url: &str, space: &str) -> anyhow::Result<()> {
        super::pairing::check_ticket_space(ticket_url, space)
    }

    /// Refuses a saved session that names another Space.
    pub fn check_saved_origin(space: &str, saved: &str) -> anyhow::Result<()> {
        super::pairing::check_saved_origin(space, saved)
    }

    /// Whether two Space URLs name the same origin.
    pub fn same_origin(left: &str, right: &str) -> anyhow::Result<bool> {
        super::pairing::same_origin(left, right)
    }

    /// Whether pairing may go ahead: a terminal or an explicit yes.
    pub fn confirmation_needed(yes: bool, interactive: bool) -> anyhow::Result<bool> {
        super::pairing::confirmation_needed(yes, interactive)
    }

    /// Whether an answer means yes.
    pub fn answer_is_yes(answer: &str) -> bool {
        super::pairing::answer_is_yes(answer)
    }

    /// The command-socket URL the channel talks to.
    pub fn socket_url(space_url: &str) -> anyhow::Result<String> {
        super::channel::socket_url(space_url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_reconnect_delays_keep_the_exponential_sequence() {
        let mut current = RECONNECT_MIN;
        let delays = (0..8)
            .map(|_| {
                let (base, next) = next_reconnect_delay(false, 1, current);
                current = next;
                base
            })
            .collect::<Vec<_>>();
        assert_eq!(
            delays,
            [1, 2, 4, 8, 16, 32, 60, 60].map(Duration::from_secs)
        );
    }

    #[test]
    fn hosted_workers_reconnect_quickly_through_the_lease_window() {
        let mut current = RECONNECT_MIN;
        for failure in 1..=20 {
            let (base, next) = next_reconnect_delay(true, failure, current);
            assert_eq!(base, Duration::from_secs(1), "failure {failure}");
            current = next;
        }
        assert_eq!(current, Duration::from_secs(2));
        for (failure, expected) in (21..).zip([2, 4, 8, 16, 32, 60, 60]) {
            let (base, next) = next_reconnect_delay(true, failure, current);
            assert_eq!(base, Duration::from_secs(expected));
            current = next;
        }
    }
}
