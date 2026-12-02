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

pub(crate) use channel::http_status;
use channel::{refused_by_proxy, refused_credential};
pub use pairing::pair;
use pairing::{
    Config, config_directory, denied_paths, hidden_roots, normalized_worker_url, refuse_workspace,
};
pub(crate) use pairing::{
    credential_path, display_pairing_code, machine_name, migrate_legacy_credential,
    normalized_any_space_url,
};

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result};
use neha::id::Id;
use neha_computer::LocalRuntime;
use neha_computer::channel::AccessFrame;
use rand::RngExt as _;

use crate::signals;
use neha_space::diagnostics::scrub_error;

/// What makes one cached runtime different from another: a base runtime holds
/// the Bot's opened folder and, for a granted Bot, the sandboxed mode, and it
/// is kept across reconnects.
///
/// It holds no grant and no run directory: those are opened for each request,
/// so a directory archived and rebuilt between two runs is never served through
/// an older descriptor.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RuntimeKey {
    bot: String,
    full_access: bool,
}

type Runtimes = Arc<Mutex<HashMap<RuntimeKey, Arc<LocalRuntime>>>>;

/// How long the daemon waits before it reconnects to its Space.
/// The first retry delay after a channel that never acknowledged.
const RECONNECT_MIN: Duration = Duration::from_secs(1);

/// The longest retry delay; a Space that stays away is retried at this pace.
const RECONNECT_MAX: Duration = Duration::from_secs(60);

/// Starts the daemon with the saved pairing.
pub async fn run(workspace: Option<PathBuf>) -> Result<()> {
    // A session credential left in the working directory by the old resolver
    // is a secret a Bot could read; refuse to serve when it cannot be cleaned.
    migrate_legacy_credential()?;
    let mut config = Config::load()?;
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
        fence()?;
    }
    let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
    // One signal future spans the whole reconnect loop: a stop delivered while
    // a channel is closing must not be lost in the gap between two selects.
    let mut shutdown = signals::Stop::install().context("cannot listen for a stop signal")?;
    let mut wait = std::pin::pin!(shutdown.wait());
    let mut retry = RECONNECT_MIN;
    loop {
        let acknowledged = Arc::new(AtomicBool::new(false));
        let served = tokio::select! {
            reason = &mut wait => {
                stop(reason);
                return Ok(());
            }
            served = channel::connect_and_serve(
                &config,
                &hidden,
                &denied,
                worker,
                Arc::clone(&runtimes),
                &acknowledged,
            ) => served,
        };
        if let Err(error) = served {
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
            tracing::warn!(
                target: "neha::computer",
                event = "computer.connect.failed",
                error_message = scrub_error(&format!("{error:#}")).as_str(),
                retry_ms = u64::try_from(retry.as_millis()).unwrap_or(u64::MAX),
                "the Local Computer lost its channel and will reconnect"
            );
        }
        if acknowledged.load(Ordering::Relaxed) {
            retry = RECONNECT_MIN;
        }
        let delay = retry + Duration::from_millis(rand::rng().random_range(0..250));
        tokio::select! {
            reason = &mut wait => {
                stop(reason);
                return Ok(());
            }
            () = tokio::time::sleep(delay) => {}
        }
        retry = (retry * 2).min(RECONNECT_MAX);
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

/// Refuses a machine whose commands bubblewrap cannot fence.
///
/// A Windows Computer is a managed workspace runtime. It has no bubblewrap;
/// its shell is limited to the Bot's folder by the runtime's working directory
/// and file tools, and approvals remain the command authority.
#[cfg(windows)]
fn fence() -> Result<()> {
    tracing::warn!(
        target: "neha::computer",
        event = "computer.unsandboxed",
        platform = "windows",
        reason = "no_sandbox",
        "commands run with the machine user's rights in the Bot's folder; this build has no sandbox"
    );
    Ok(())
}

/// Refuses a machine whose commands bubblewrap cannot fence.
#[cfg(not(windows))]
fn fence() -> Result<()> {
    LocalRuntime::probe_sandbox().context("this machine cannot fence Bot commands")?;

    Ok(())
}

/// Opens the managed runtime a Hosted worker uses for one Bot.
fn worker_base(config: &Config, bot: &str) -> Result<LocalRuntime, String> {
    let folder = folder_for(&config.workspace, bot)?;
    std::fs::create_dir_all(&folder)
        .map_err(|error| format!("cannot create {}: {error}", folder.display()))?;
    LocalRuntime::worker(&config.workspace).map_err(|error| error.to_string())
}

/// Opens a Hosted worker run in the Bot's directory.
fn worker_runtime(config: &Config, bot: &str) -> Result<Arc<LocalRuntime>, String> {
    let folder = folder_for(&config.workspace, bot)?;
    std::fs::create_dir_all(&folder)
        .map_err(|error| format!("cannot create {}: {error}", folder.display()))?;
    let runtime = LocalRuntime::worker(&config.workspace).map_err(|error| error.to_string())?;
    runtime
        .with_working_dir(&folder.to_string_lossy())
        .map(Arc::new)
        .map_err(|error| error.to_string())
}

/// Returns the runtime for one action, in either a worker or a Local daemon.
#[allow(clippy::too_many_arguments)]
fn bot_runtime(
    config: &Config,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    runtimes: &Runtimes,
    bot: &str,
    access: &AccessFrame,
    working_dir: Option<&str>,
    worker: bool,
) -> Result<Arc<LocalRuntime>, String> {
    if worker {
        return worker_runtime(config, bot);
    }
    machine(config, hidden, denied, runtimes, bot, access, working_dir)
}

/// Returns this Bot's runtime with one request's access and run directory.
///
/// `working_dir` is the directory the run works in. Without full access it is
/// also that run's one-off write root, so the shell may write there and a
/// relative file path resolves against it. The access-specific directories are
/// opened here for this request only; the cached base holds none of them.
fn machine(
    config: &Config,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    runtimes: &Runtimes,
    bot: &str,
    access: &AccessFrame,
    working_dir: Option<&str>,
) -> Result<Arc<LocalRuntime>, String> {
    let base = machine_base(config, hidden, denied, runtimes, bot, access.full_access)?;
    let runtime = base
        .with_machine_access(access.full_access, &access.write_roots, working_dir)
        .map_err(|error| error.to_string())?;

    Ok(Arc::new(runtime))
}

/// Returns this Bot's opened runtime base, opening it on first use.
///
/// The base holds the Bot's folder descriptor and the sandbox decision for its
/// access model. A full-access base is opened without a scan or a bubblewrap
/// probe; a granted base is scanned and fenced once per connection.
#[allow(clippy::too_many_arguments)]
fn machine_base(
    config: &Config,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    runtimes: &Runtimes,
    bot: &str,
    full_access: bool,
) -> Result<Arc<LocalRuntime>, String> {
    // The Bot must be one identifier component; reject anything else before
    // touching the filesystem.
    folder_for(&config.workspace, bot)?;

    let key = RuntimeKey {
        bot: bot.to_owned(),
        full_access,
    };
    let mut runtimes = runtimes
        .lock()
        .map_err(|_| "the runtime table is locked".to_owned())?;
    match runtimes.entry(key) {
        Entry::Occupied(entry) => Ok(Arc::clone(entry.get())),
        Entry::Vacant(entry) => {
            // Windows has no directory descriptors or bubblewrap. The managed
            // runtime creates the Bot folder, keeps its file tools inside that
            // folder, and supports the same actions.
            #[cfg(windows)]
            let runtime = {
                let folder = folder_for(&config.workspace, bot)?;
                std::fs::create_dir_all(&folder)
                    .map_err(|error| format!("cannot create {}: {error}", folder.display()))?;
                LocalRuntime::machine_with_hidden(&folder, hidden.to_vec())
                    .map_err(|error| error.to_string())?
                    .with_denied(denied.to_vec())
            };
            // Open the workspace root without following a symlink, then walk
            // the Bot's folder through descriptors: a swapped path component
            // can never redirect the runtime outside its folder.
            #[cfg(not(windows))]
            let runtime = {
                let root = LocalRuntime::open_workspace(&config.workspace)
                    .map_err(|error| error.to_string())?;
                if full_access {
                    // The owner gave the Bot the machine user's own rights: no
                    // sandbox is probed and the folder is not scanned, because the
                    // Bot's own links are its business and this must work on a
                    // machine whose bubblewrap cannot start a sandbox.
                    LocalRuntime::full_access(&root, bot).map_err(|error| error.to_string())?
                } else {
                    LocalRuntime::machine_at(&root, bot, hidden.to_vec())
                        .map_err(|error| error.to_string())?
                        .with_denied(denied.to_vec())
                }
            };
            Ok(Arc::clone(entry.insert(Arc::new(runtime))))
        }
    }
}

/// Returns the folder a Bot works in, refusing a name that is not an identifier.
fn folder_for(workspace: &Path, bot: &str) -> Result<PathBuf, String> {
    let id: Id = bot
        .parse()
        .map_err(|_| format!("the Space named a Bot {bot:?}, which is not an identifier"))?;

    Ok(workspace.join(id.to_string()))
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
    pub struct TestControls(super::channel::Controls);

    impl Default for TestControls {
        fn default() -> Self {
            Self(Arc::new(
                Mutex::new(super::channel::ControlState::default()),
            ))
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
        super::channel::serve_channel(&config.0, hidden, denied, false, socket, runtimes.0).await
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
