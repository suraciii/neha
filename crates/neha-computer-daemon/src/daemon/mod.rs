//! The daemon side of a Computer: the channel to a Space and the worker runtime.
//!
//! A Local Computer's `neha computer run` and a Hosted Computer's
//! `neha-worker` share this module: [`channel`] speaks the Computer channel,
//! [`screen`] owns the desktops, and [`serve_space`] reconnects to one Space
//! and serves it until the process stops. The Hosted Worker entry point
//! [`worker`] and the multicall binary read their settings from the container
//! environment ([`Config::from_worker_env`]); pairing and the Local Computer's
//! daemon orchestration stay in `neha-app`.
//!
//! `neha-computer-daemon` is a separate crate so `neha-loop`, which only needs
//! the runtime seam, and `neha-space`, which never connects out over a Computer
//! channel, stay free of the daemon's WebSocket/TLS client stack and GUI
//! platform libraries.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result};
use rand::RngExt as _;

use crate::ProcessManager;
use crate::resident::Runtimes;
use crate::signals;

pub mod bot;
pub mod channel;
mod config;
mod desktop_events;
pub mod diag;
pub mod egress;
mod endpoints;
mod lock;
mod process;
pub mod screen;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod update;
pub mod update_engine;
mod update_pending;
mod update_task;
pub mod work;

pub use channel::{
    ChannelTimings, connect_websocket, http_status, refused_by_proxy, refused_credential,
    unconfirmed_trees,
};
pub use config::{
    BRIDGE_GATE_ENV, BRIDGE_ORIGIN_ENV, BotBridge, BridgeAccess, Config, DirectTarget,
    config_directory, config_directory_from, is_loopback_host, is_loopback_space_url,
    localhost_subdomain_target, normalized_any_space_url, normalized_space_url,
    normalized_worker_url, resolve_localhost_subdomain, same_origin, space_key_for, space_key_of,
    standard_config_directory, usable_workspace,
};
pub use desktop_events::{DesktopInboundEvent, DesktopPowerCell};
pub use lock::{DaemonLock, any_daemon_is_serving, daemon_is_serving};
pub use screen::{MachineControl, MachineControls};
pub use update::{
    detect_update_capability, detect_update_capability_for, detect_update_capability_for_trust,
    detect_update_capability_with_trust,
};
pub use update_engine::{
    CheckReport, IDLE_TIMEOUT, Limits, MAX_ARTIFACT_BYTES, PRERUN_TIMEOUT, Progress, ProgressSink,
    SpaceSource, TRUST_SPACE_BUILDS_ENV, TrustPolicy, UPDATE_PUBKEY_ENV, UpdateEngine, UpdateError,
    UpdateRequest, is_same_origin_relative,
};
pub use update_pending::{HANDSHAKE_WINDOW, clear_for_space as clear_pending_update_for_space};
pub use work::WorkTracker;

/// What a Local Computer daemon needs from the machine's pairing table.
///
/// The default comes from a closure that only persists, so a host that has
/// not implemented the pre-creation check keeps working unchanged. A host that
/// owns other Spaces' Workspaces implements [`WorkspaceStoreHook::check`] (or
/// builds one with [`workspace_store_with_check`]).
pub trait WorkspaceStoreHook: Send + Sync {
    /// Checks whether `candidate` overlaps another Space's Workspace or a
    /// protected directory before the daemon creates anything on disk.
    ///
    /// The candidate may not exist yet; the host resolves its existing prefix.
    fn check(&self, _candidate: &Path) -> Result<(), String> {
        Ok(())
    }

    /// Persists a Local Computer's new working directory in the machine's
    /// pairing table and returns the canonical directory to serve.
    ///
    /// The error is a value-free sentence shown to the owner.
    fn persist(&self, candidate: &Path) -> Result<PathBuf, String>;

    /// Persists a Local Computer's new background-process limit in the
    /// machine's pairing table.
    ///
    /// The default refuses: a host that has not wired a pairing table cannot
    /// save the change, and the daemon reports that refusal to the owner.
    fn persist_max_background_processes(&self, _limit: usize) -> Result<(), String> {
        Err("this Computer cannot save its background process limit".to_owned())
    }
}

impl<F> WorkspaceStoreHook for F
where
    F: Fn(&Path) -> Result<PathBuf, String> + Send + Sync + 'static,
{
    fn persist(&self, candidate: &Path) -> Result<PathBuf, String> {
        self(candidate)
    }
}

/// The pairing table hooks a Local Computer daemon uses.
pub type WorkspaceStore = std::sync::Arc<dyn WorkspaceStoreHook>;

/// Builds a Workspace store whose pre-creation check runs before any directory
/// is created.
///
/// The check runs before `create_dir_all`, so a candidate that overlaps
/// another Space's Workspace is refused without leaving an empty directory
/// behind. The persist hook runs after the directory exists and is canonical.
pub fn workspace_store_with_check<C, P, L>(
    check: C,
    persist: P,
    persist_max_background_processes: L,
) -> WorkspaceStore
where
    C: Fn(&Path) -> Result<(), String> + Send + Sync + 'static,
    P: Fn(&Path) -> Result<PathBuf, String> + Send + Sync + 'static,
    L: Fn(usize) -> Result<(), String> + Send + Sync + 'static,
{
    struct Store<C, P, L> {
        check: C,
        persist: P,
        persist_max_background_processes: L,
    }
    impl<C, P, L> WorkspaceStoreHook for Store<C, P, L>
    where
        C: Fn(&Path) -> Result<(), String> + Send + Sync + 'static,
        P: Fn(&Path) -> Result<PathBuf, String> + Send + Sync + 'static,
        L: Fn(usize) -> Result<(), String> + Send + Sync + 'static,
    {
        fn check(&self, candidate: &Path) -> Result<(), String> {
            (self.check)(candidate)
        }

        fn persist(&self, candidate: &Path) -> Result<PathBuf, String> {
            (self.persist)(candidate)
        }

        fn persist_max_background_processes(&self, limit: usize) -> Result<(), String> {
            (self.persist_max_background_processes)(limit)
        }
    }
    Arc::new(Store {
        check,
        persist,
        persist_max_background_processes,
    })
}

/// The shared context for a request that could not reach its Space.
pub const SPACE_UNREACHABLE: &str = "the Space could not be reached";

/// How long the daemon waits before it reconnects to its Space.
/// The first retry delay after a channel that never acknowledged.
const RECONNECT_MIN: Duration = Duration::from_secs(1);

/// How many consecutive proxy refusals (HTTP 403) the daemon tolerates before
/// treating the refusal as a policy misconfiguration.
///
/// The first attempt plus the four backoffs below span 32s, so a proxy reload
/// or Host policy change has time to finish before the daemon gives up. The
/// fifth consecutive refusal ends the retry loop.
const MAX_PROXY_REFUSALS: u32 = 5;

/// The production delay before retrying after each consecutive proxy refusal
/// (HTTP 403): 2s, 5s, 10s, then 15s.
///
/// Together with [`MAX_PROXY_REFUSALS`] this covers a 32s tolerance window.
/// The schedule is independent of the ordinary reconnect backoff, which stays
/// at 1s for a Hosted Worker through its lease window.
const PROXY_REFUSAL_BACKOFF: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(15),
];

/// Returns the delay before retrying after `refusals` consecutive proxy
/// refusals (HTTP 403).
fn proxy_refusal_delay(refusals: u32) -> Duration {
    let index = usize::try_from(refusals.saturating_sub(1))
        .unwrap_or(PROXY_REFUSAL_BACKOFF.len() - 1)
        .min(PROXY_REFUSAL_BACKOFF.len() - 1);
    PROXY_REFUSAL_BACKOFF[index]
}

/// The longest retry delay; a Space that stays away is retried at this pace.
const RECONNECT_MAX: Duration = Duration::from_secs(60);

/// How long the daemon waits after the Space refused its channel version or
/// after an `update_only` maintenance channel ended.
///
/// An old daemon cannot become compatible by retrying: its owner must update
/// it (or the Space must be updated). Probing at this slow pace still notices
/// a Space that catches up, without a reconnect loop that floods stderr or
/// the Space.
pub(crate) const VERSION_REJECTION_BACKOFF: Duration = Duration::from_secs(300);

/// How long a Worker may stay unable to reach any Space before it ends itself.
///
/// A Space that went away for good leaves the container running with nobody to
/// bill or stop it. Its Supervisor is the authority that restores it, so once a
/// Worker has been unreachable for this long and has no background process left
/// to serve, it exits and lets the Supervisor replace it. A Local Computer
/// never self-exits: it can wait for the Space its User paired.
const ORPHAN_DISCONNECT: Duration = Duration::from_secs(30 * 60);

/// The environment variable that overrides [`ORPHAN_DISCONNECT`].
const ORPHAN_DISCONNECT_ENV: &str = "NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS";

/// Reads one configured orphan window.
///
/// A value that is not a positive number of seconds is not a window this
/// Worker can honor, and the caller keeps the default instead of guessing.
fn parse_orphan_disconnect(value: &str) -> Option<Duration> {
    value
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
}

/// Returns the orphan window this Worker was configured with.
fn orphan_disconnect_timeout() -> Duration {
    let Ok(value) = std::env::var(ORPHAN_DISCONNECT_ENV) else {
        return ORPHAN_DISCONNECT;
    };
    let Some(timeout) = parse_orphan_disconnect(&value) else {
        tracing::warn!(
            target: "neha::computer",
            event = "computer.orphan.config",
            variable = ORPHAN_DISCONNECT_ENV,
            "the orphan disconnect window is not a positive number of seconds; using the default"
        );
        return ORPHAN_DISCONNECT;
    };
    timeout
}

/// Whether a Worker that has been unreachable this long must end itself.
///
/// A background process legitimately outlives the channel, so it keeps the
/// Worker alive past the orphan window. It does not outlive its own hard limit:
/// a process still running after that limit means the Worker is stuck, not
/// working, and the Worker ends with it.
fn orphaned(unreachable: Duration, orphan_after: Duration, background_running: bool) -> bool {
    if background_running {
        unreachable >= neha_computer::local::HOSTED_BACKGROUND_MAX_TTL
    } else {
        unreachable >= orphan_after
    }
}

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

/// Builds the machine-wide physical-screen gate from its lock file.
///
/// The caller resolves the lock path because it depends on the machine's own
/// directories; every daemon of one OS user/session must contend for it.
pub fn machine_controls(lock_path: PathBuf) -> MachineControls {
    Arc::new(Mutex::new(MachineControl::with_lock_file(lock_path)))
}

/// Reads the pending self-update record for one Space's daemon.
///
/// A Computer home that cannot be named leaves nothing to settle: the daemon
/// still serves, and an update that is asked for names the reason.
fn update_handshake(
    config: &Config,
    computer_home: Option<&Path>,
) -> Result<channel::UpdateHandshake> {
    let Some(computer_home) = computer_home
        .map(Path::to_path_buf)
        .or_else(|| config_directory().ok())
    else {
        tracing::warn!(
            target: "neha::computer",
            event = "computer.update.skipped",
            "the Computer home is not usable; a pending update cannot be confirmed or rolled back"
        );
        return Ok(channel::UpdateHandshake::none());
    };
    let raw_exe = std::env::current_exe().context("cannot locate the running executable")?;
    let current_exe = std::fs::canonicalize(&raw_exe).unwrap_or(raw_exe);
    channel::UpdateHandshake::load(computer_home, &config.space_key, &current_exe)
}

/// Aborts a spawned background task whenever the owning scope returns.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Runs this container as one Hosted Computer's worker.
///
/// The container is the sandbox. The worker takes its identity, token, Space
/// origin, and Workspace mount from the container environment, serves the
/// Computer channel, and starts no nested bubblewrap.
pub async fn worker() -> Result<()> {
    let config = Config::from_worker_env()?;
    println!("Hosted Computer worker {} is starting.", config.computer);
    println!("Working directory: {}", config.workspace.display());
    let (stop_tx, stopped) = tokio::sync::watch::channel(false);
    let mut shutdown = signals::Stop::install().context("cannot listen for a stop signal")?;
    let serving = serve_space(config, true, Vec::new(), Vec::new(), stopped, None, None);
    tokio::pin!(serving);
    tokio::select! {
        result = &mut serving => result,
        reason = shutdown.wait() => {
            stop(reason);
            stop_tx.send_replace(true);
            // A channel that ends because this daemon asked it to reports the
            // stopped writer; that is the expected end, not a failure. Every
            // other answer - a tree that did not confirm its exit included -
            // is the channel's own.
            match serving.await {
                Err(error)
                    if error
                        .downcast_ref::<channel::ChannelStopped>()
                        .is_some() =>
                {
                    Ok(())
                }
                other => other,
            }
        }
    }
}

/// Whether `error` says this daemon asked the channel to stop.
///
/// The channel answers a requested stop with its own type so a caller can tell
/// a clean stop from a writer that really failed; this keeps that test in one
/// place for every entry point.
#[must_use]
pub fn stopped_by_request(error: &anyhow::Error) -> bool {
    error.downcast_ref::<channel::ChannelStopped>().is_some()
}

/// Serves one Space until the daemon stops, reconnecting after every failure.
///
/// Each Space gets its own runtime cache and backoff, so one Space going away,
/// or refusing this machine's credential, never disturbs another.
///
/// One process manager serves the whole daemon, not one connection: a
/// background session outlives the WebSocket that started it, and the next
/// connection must find it again. Its scope carries a random boot id minted
/// here, so a restarted daemon never mints a session id an earlier boot used.
pub async fn serve_space(
    config: Config,
    worker: bool,
    hidden: Vec<PathBuf>,
    denied: Vec<PathBuf>,
    stopped: tokio::sync::watch::Receiver<bool>,
    machine: Option<MachineControls>,
    workspace_store: Option<WorkspaceStore>,
) -> Result<()> {
    serve_space_with_work(
        config,
        worker,
        hidden,
        denied,
        stopped,
        machine,
        workspace_store,
        Arc::new(work::WorkTracker::default()),
        None,
        None,
    )
    .await
}

/// Runtime dependencies for [`serve_space_with_options`].
struct ServeSpaceOptions {
    clock: Arc<dyn neha::clock::Clock>,
    timings: ChannelTimings,
    computer_home: Option<PathBuf>,
    desktop_managed: Option<bool>,
    desktop_inbound: Option<tokio::sync::broadcast::Sender<DesktopInboundEvent>>,
    desktop_power: Option<DesktopPowerCell>,
}

impl Default for ServeSpaceOptions {
    fn default() -> Self {
        Self {
            clock: Arc::new(neha_net::clock::SystemClock),
            timings: ChannelTimings::default(),
            computer_home: None,
            desktop_managed: None,
            desktop_inbound: None,
            desktop_power: None,
        }
    }
}

/// Serves one Space with the work tracker shared by every channel in this
/// daemon process. Executable replacement interrupts all of them.
#[allow(clippy::too_many_arguments)]
pub async fn serve_space_with_work(
    config: Config,
    worker: bool,
    hidden: Vec<PathBuf>,
    denied: Vec<PathBuf>,
    stopped: tokio::sync::watch::Receiver<bool>,
    machine: Option<MachineControls>,
    workspace_store: Option<WorkspaceStore>,
    work: Arc<work::WorkTracker>,
    desktop_inbound: Option<tokio::sync::broadcast::Sender<DesktopInboundEvent>>,
    desktop_power: Option<DesktopPowerCell>,
) -> Result<()> {
    serve_space_with_options(
        config,
        worker,
        hidden,
        denied,
        stopped,
        machine,
        workspace_store,
        work,
        ServeSpaceOptions {
            desktop_inbound,
            desktop_power,
            ..ServeSpaceOptions::default()
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn serve_space_with_options(
    config: Config,
    worker: bool,
    hidden: Vec<PathBuf>,
    denied: Vec<PathBuf>,
    mut stopped: tokio::sync::watch::Receiver<bool>,
    machine: Option<MachineControls>,
    workspace_store: Option<WorkspaceStore>,
    work: Arc<work::WorkTracker>,
    options: ServeSpaceOptions,
) -> Result<()> {
    let ServeSpaceOptions {
        clock,
        timings,
        computer_home,
        desktop_managed,
        desktop_inbound,
        desktop_power,
    } = options;
    let desktop_managed =
        desktop_managed.unwrap_or_else(|| !worker && desktop_events::desktop_managed());
    let desktop_power =
        desktop_power.unwrap_or_else(|| DesktopPowerCell::from_environment(desktop_managed));
    // Refuse a saved Space URL this build cannot serve before opening
    // anything: a Local Computer keeps the origin it paired with (loopback or
    // a remote https Space); a worker must reach the public origin its
    // Supervisor injected.
    if worker {
        normalized_worker_url(&config.space_url).context("the worker Space URL is not usable")?;
    }
    let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
    // The active Working Directory lives for the whole daemon, not one
    // connection: a change acknowledged on one channel is reported in the next
    // greeting and served to every later Run.
    let active_workspace = Arc::new(std::sync::RwLock::new(config.workspace.clone()));
    // The roots this daemon previously served, so a Run pinned before a
    // working-directory change keeps reaching the directory it started in.
    let workspace_history = Arc::new(Mutex::new(HashSet::new()));
    let boot_id = boot_token();
    let processes: Arc<ProcessManager> = Arc::new(
        ProcessManager::with_scope(format!("{}-{boot_id}", config.computer))
            .with_max_background_per_computer(config.max_background_processes),
    );
    let _process_busy = work.register_busy_probe({
        let processes = Arc::clone(&processes);
        Arc::new(move || processes.run_bound_active())
    });
    // A self-update this executable owes a report for is settled by the first
    // greeting the Space acknowledges; a new executable that is not
    // acknowledged inside its window is replaced by the previous one.
    let handshake: Arc<channel::UpdateHandshake> = if worker {
        Arc::new(channel::UpdateHandshake::none())
    } else {
        Arc::new(update_handshake(&config, computer_home.as_deref())?)
    };
    let _handshake_timer = handshake.deadline().map(|deadline| {
        AbortOnDrop(tokio::spawn({
            let handshake = Arc::clone(&handshake);
            let mut stopped = stopped.clone();
            let work = Arc::clone(&work);
            async move {
                if *stopped.borrow_and_update() {
                    return;
                }
                tokio::select! {
                    biased;
                    // A daemon that is stopping on request rolls nothing back.
                    _ = stopped.changed() => {}
                    () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                        // Coordinate rollback with active work on other Spaces
                        // without letting a stuck updater block recovery forever,
                        // and abort immediately if a stop arrives while waiting.
                        let _gate = tokio::select! {
                            biased;
                            _ = stopped.changed() => return,
                            gate = tokio::time::timeout(
                                Duration::from_secs(5),
                                work.update(),
                            ) => gate.ok(),
                        };
                        if *stopped.borrow_and_update() {
                            return;
                        }
                        let current_exe = std::env::current_exe()
                            .ok()
                            .map(|path| std::fs::canonicalize(&path).unwrap_or(path))
                            .unwrap_or_else(|| PathBuf::from("neha"));
                        handshake.expire(&current_exe);
                    }
                }
            }
        }))
    });
    let mut retry = RECONNECT_MIN;
    let mut consecutive_failures = 0_u32;
    let mut proxy_refusals = 0_u32;
    // When this Worker last reached a Space. A Local Computer has no guard, and
    // a Worker that never answered counts its window from boot.
    let mut last_reached = worker.then(|| clock.monotonic_now());
    let orphan_after = worker
        .then(orphan_disconnect_timeout)
        .unwrap_or(ORPHAN_DISCONNECT);
    let outcome: Result<()> = loop {
        if *stopped.borrow_and_update() {
            break Ok(());
        }
        let acknowledged = Arc::new(AtomicBool::new(false));
        // One channel attempt at a time. A stop delivered while the channel is
        // closing must not be lost in the gap between two selects.
        let (channel_stop, _) = tokio::sync::watch::channel(false);
        let mut serving = std::pin::pin!(channel::connect_and_serve(
            &config,
            &hidden,
            &denied,
            worker,
            Arc::clone(&runtimes),
            Arc::clone(&processes),
            &acknowledged,
            channel_stop.clone(),
            machine.clone(),
            Arc::clone(&active_workspace),
            Arc::clone(&workspace_history),
            workspace_store.clone(),
            &handshake,
            work.clone(),
            timings,
            computer_home.as_deref(),
            desktop_managed,
            desktop_inbound.clone(),
            desktop_power.clone(),
        ));
        let (served, stop_asked) = tokio::select! {
            () = stop_requested(&mut stopped) => {
                // The connect future may already have started DNS on Tokio's
                // blocking pool. Always join its ordinary cancellation path
                // before the runtime shuts down.
                channel_stop.send_replace(true);
                // The channel's own answer says whether every managed tree
                // confirmed its exit; a daemon that stopped on request must
                // report that as loudly as one that failed on its own.
                // The error keeps its type: the Worker and the Local Computer
                // tell an asked-for stop from a tree that did not confirm its
                // exit by it, and stringifying it here would hide both.
                (serving.await, true)
            }
            served = &mut serving => (served, false),
        };
        if stop_asked {
            break served;
        }
        let mut proxy_refusal = false;
        let failed = match served {
            Ok(()) => {
                proxy_refusals = 0;
                None
            }
            Err(error) => {
                // A tree that could not confirm its exit is not a lost
                // connection: reconnecting would hide a process still running.
                if channel::unconfirmed_trees(&error) {
                    tracing::error!(
                        target: "neha::computer",
                        event = "computer.connect.failed",
                        space_key = %config.space_key,
                        space_url = %config.space_url,
                        computer_id = %config.computer,
                        reason = "unconfirmed_trees",
                        error_kind = "unconfirmed_trees",
                        "managed sessions did not confirm their exit; not reconnecting"
                    );
                    desktop_events::emit(desktop_events::DesktopControlEvent::ConnectFailed {
                        reason: "unconfirmed_trees".to_owned(),
                    });
                    break Err(error);
                }
                if worker && error.downcast_ref::<channel::ChannelPanic>().is_some() {
                    tracing::error!(
                        target: "neha::computer",
                        event = "computer.connect.failed",
                        space_key = %config.space_key,
                        space_url = %config.space_url,
                        computer_id = %config.computer,
                        reason = "channel_panic",
                        error_kind = "channel_panic",
                        retry_ms = 0,
                        "the Worker channel panicked; exiting for the Supervisor"
                    );
                    desktop_events::emit(desktop_events::DesktopControlEvent::ConnectFailed {
                        reason: "channel_panic".to_owned(),
                    });
                    break Err(error);
                }
                // A Space that rejected this machine's credential with a 401
                // will keep rejecting it until the machine pairs again;
                // retrying forever would hide that from the User. A 403 is a
                // proxy or Host policy answer instead: a proxy reload or
                // policy change can refuse an upgrade briefly, so it gets its
                // own wide backoff window and is never reported as a revoked
                // credential.
                if channel::refused_by_proxy(&error) {
                    proxy_refusal = true;
                    proxy_refusals = proxy_refusals.saturating_add(1);
                    if proxy_refusals >= MAX_PROXY_REFUSALS {
                        tracing::error!(
                            target: "neha::computer",
                            event = "computer.connect.failed",
                            space_key = %config.space_key,
                            space_url = %config.space_url,
                            computer_id = %config.computer,
                            reason = "proxy",
                            error_kind = "proxy",
                            "the Space's proxy refused this Computer's channel after its retry window"
                        );
                        desktop_events::emit(desktop_events::DesktopControlEvent::ConnectFailed {
                            reason: "proxy".to_owned(),
                        });
                        break Err(error);
                    }
                } else {
                    proxy_refusals = 0;
                    if channel::refused_credential(&error) {
                        tracing::error!(
                            target: "neha::computer",
                            event = "computer.connect.failed",
                            space_key = %config.space_key,
                            space_url = %config.space_url,
                            computer_id = %config.computer,
                            reason = "credential",
                            error_kind = "credential",
                            "the Space refused this Computer's credential and will not be retried"
                        );
                        desktop_events::emit(desktop_events::DesktopControlEvent::ConnectFailed {
                            reason: "credential".to_owned(),
                        });
                        break Err(error);
                    }
                }
                Some(error)
            }
        };
        if let Some(last_reached) = last_reached.as_mut() {
            // A channel that was acknowledged reached the Space until this
            // failure: only a run of attempts that never got through counts as
            // an orphan.
            let now = clock.monotonic_now();
            if acknowledged.load(Ordering::Relaxed) {
                *last_reached = now;
            }
            let unreachable = now.saturating_duration_since(*last_reached);
            let background_running = processes
                .background_processes()
                .iter()
                .any(|session| !session.exited);
            if orphaned(unreachable, orphan_after, background_running) {
                tracing::error!(
                    target: "neha::computer",
                    event = "computer.orphan.exit",
                    space_key = %config.space_key,
                    space_url = %config.space_url,
                    computer_id = %config.computer,
                    unreachable_ms = u64::try_from(unreachable.as_millis()).unwrap_or(u64::MAX),
                    background_running,
                    "the Worker cannot reach any Space; exiting so its Supervisor can restore it"
                );
                break Ok(());
            }
        }
        // A Space that refused this Computer's channel version, or an
        // `update_only` channel that ended, is not an ordinary failure: the
        // daemon cannot reconnect its way into compatibility, so it probes
        // at the wide backoff pace instead of growing the 1s..60s schedule.
        let version_reason = failed.as_ref().and_then(channel::version_rejection_reason);
        let maintenance_ended = failed.as_ref().is_some_and(channel::maintenance_ended);
        let version_backoff = version_reason.is_some() || maintenance_ended;
        if acknowledged.load(Ordering::Relaxed) || version_backoff {
            consecutive_failures = 0;
            retry = RECONNECT_MIN;
            proxy_refusals = 0;
        } else if !proxy_refusal {
            consecutive_failures = consecutive_failures.saturating_add(1);
        }
        let (base, next_retry) = if version_backoff {
            (VERSION_REJECTION_BACKOFF, retry)
        } else if proxy_refusal {
            // A proxy refusal keeps its own schedule and does not advance the
            // ordinary reconnect backoff.
            (proxy_refusal_delay(proxy_refusals), retry)
        } else {
            next_reconnect_delay(worker, consecutive_failures, retry)
        };
        if let Some(error) = failed {
            if let Some(reason) = version_reason {
                // The Desktop shell reads `reason` to distinguish a daemon
                // that needs updating from a Space that is older than it.
                tracing::warn!(
                    target: "neha::computer",
                    event = "computer.connect.failed",
                    space_key = %config.space_key,
                    space_url = %config.space_url,
                    computer_id = %config.computer,
                    reason,
                    error_message = neha::diagnostics::scrub_error(&format!("{error:#}")).as_str(),
                    retry_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX),
                    "the Space refused this Computer's channel version; retrying at the wide backoff"
                );
                desktop_events::emit(desktop_events::DesktopControlEvent::ConnectFailed {
                    reason: reason.to_owned(),
                });
            } else if maintenance_ended {
                // `computer.update_required` already told the owner what the
                // machine needs; a maintenance channel that ended is retried
                // at the same slow pace and must not look like a lost working
                // channel.
                tracing::debug!(
                    target: "neha::computer",
                    event = "computer.maintenance.ended",
                    space_key = %config.space_key,
                    space_url = %config.space_url,
                    computer_id = %config.computer,
                    error_message = neha::diagnostics::scrub_error(&format!("{error:#}")).as_str(),
                    retry_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX),
                    "the update_only maintenance channel ended; retrying at the wide backoff"
                );
            } else {
                tracing::warn!(
                    target: "neha::computer",
                    event = "computer.connect.failed",
                    space_key = %config.space_key,
                    space_url = %config.space_url,
                    computer_id = %config.computer,
                    error_message = neha::diagnostics::scrub_error(&format!("{error:#}")).as_str(),
                    retry_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX),
                    "the Local Computer lost its channel and will reconnect"
                );
                desktop_events::emit(desktop_events::DesktopControlEvent::ConnectFailed {
                    reason: "unreachable".to_owned(),
                });
            }
        }
        let delay = base + Duration::from_millis(rand::rng().random_range(0..250));
        tokio::select! {
            () = stop_requested(&mut stopped) => break Ok(()),
            () = clock.sleep(delay) => {}
        }
        retry = next_retry;
    };
    // Every exit path waits for the trees this daemon started before the
    // process ends, so a stop command never leaves an orphan. A tree the
    // platform could not confirm is reported as the same typed error the
    // channel uses, never silently forgotten.
    let unconfirmed = processes.shutdown_and_wait().await;
    if unconfirmed > 0 {
        return Err(channel::UnconfirmedTrees(unconfirmed).into());
    }
    outcome
}

/// Mints the random generation one daemon process is scoped by.
///
/// A 128-bit random value cannot repeat across daemon restarts, so a
/// restarted daemon never reuses a session id the Space still remembers from
/// the previous boot. Unlike a connection token it is minted once for the
/// whole process, so a reconnect keeps every live background session's id.
fn boot_token() -> String {
    format!("{:032x}", rand::random::<u128>())
}

/// Waits until the shared stop channel asks this Space's channel to end.
async fn stop_requested(stopped: &mut tokio::sync::watch::Receiver<bool>) {
    if *stopped.borrow_and_update() {
        return;
    }
    // The supervisor holds the sender for the whole run; a dropped sender
    // means the daemon is going away too.
    let _ = stopped.changed().await;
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
            error_message = neha::diagnostics::scrub_error(&error.to_string()).as_str(),
            "the Local Computer cannot listen for a stop signal"
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use futures_util::{SinkExt as _, StreamExt as _};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::{broadcast, oneshot, watch};
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::Message;

    use crate::{DeviceFrame, HostFrame};

    use super::{
        ChannelTimings, MAX_PROXY_REFUSALS, ORPHAN_DISCONNECT, PROXY_REFUSAL_BACKOFF,
        RECONNECT_MIN, ServeSpaceOptions, VERSION_REJECTION_BACKOFF, boot_token,
        next_reconnect_delay, orphaned, parse_orphan_disconnect, proxy_refusal_delay,
    };
    use neha::clock::{Clock as _, ManualClock};
    use neha::computer::DesktopPowerState;

    /// A Worker whose Space went away for good must not sit in its container
    /// forever, and a background process must not pin it past its own limit.
    #[test]
    fn a_worker_ends_only_after_its_orphan_window_and_its_background_work() {
        let window = ORPHAN_DISCONNECT;
        assert!(!orphaned(window - Duration::from_secs(1), window, false));
        assert!(
            orphaned(window, window, false),
            "an idle Worker that cannot reach a Space is an orphan"
        );
        // A background process legitimately outlives the Space, so it keeps the
        // Worker serving past the disconnect window...
        assert!(!orphaned(window, window, true));
        assert!(!orphaned(window * 3, window, true));
        // ...but not past the background processes' own hard limit: one still
        // running after that means the Worker is stuck, so it ends too.
        assert!(orphaned(
            neha_computer::local::HOSTED_BACKGROUND_MAX_TTL,
            window,
            true
        ));
    }

    /// The configured window is used as given, and an unusable value keeps the
    /// default instead of inventing a boundary.
    #[test]
    fn a_configured_orphan_window_replaces_the_default() {
        assert_eq!(
            parse_orphan_disconnect(" 120 "),
            Some(Duration::from_secs(120))
        );
        assert_eq!(parse_orphan_disconnect("7"), Some(Duration::from_secs(7)));
        for unusable in ["", "0", "-5", "soon", "1.5"] {
            assert_eq!(parse_orphan_disconnect(unusable), None, "{unusable:?}");
        }
        let long = Duration::from_secs(4 * 60 * 60);
        assert!(
            !orphaned(Duration::from_secs(3 * 60 * 60), long, false),
            "a longer configured window is honored when nothing keeps the Worker"
        );
        assert!(orphaned(long, long, false));
    }

    /// One daemon process mints its boot id once; two daemons must never share
    /// one, or a restart could reuse an id the Space still remembers.
    #[test]
    fn a_boot_generation_never_repeats() {
        let first = boot_token();
        let second = boot_token();
        assert_eq!(first.len(), 32, "a 128-bit value in hex: {first}");
        assert_ne!(first, second, "two boots share a generation");
    }

    #[test]
    fn local_reconnect_delays_keep_the_exponential_sequence() {
        let mut current = Duration::from_secs(1);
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
        assert_eq!(RECONNECT_MIN, Duration::from_secs(1));
        let mut current = Duration::from_secs(1);
        for failure in 1..=20 {
            let (base, next) = next_reconnect_delay(true, failure, current);
            assert_eq!(base, RECONNECT_MIN, "failure {failure}");
            current = next;
        }
        assert_eq!(current, Duration::from_secs(2));
        for (failure, expected) in (21..).zip([2, 4, 8, 16, 32, 60, 60]) {
            let (base, next) = next_reconnect_delay(true, failure, current);
            assert_eq!(base, Duration::from_secs(expected));
            current = next;
        }
    }

    /// A proxy refusal has its own retry window: the production schedule must
    /// cover at least 30s before the daemon gives up, while the backoff order
    /// stays increasing.
    #[test]
    fn proxy_refusals_cover_a_usable_reload_window() {
        let window: Duration = PROXY_REFUSAL_BACKOFF.iter().sum();
        assert!(
            window >= Duration::from_secs(30),
            "a 403 retry window shorter than 30s gives a proxy reload no time: {window:?}"
        );
        assert_eq!(
            PROXY_REFUSAL_BACKOFF.len() + 1,
            MAX_PROXY_REFUSALS as usize,
            "one attempt plus one backoff per tolerated refusal"
        );
        assert!(
            PROXY_REFUSAL_BACKOFF
                .windows(2)
                .all(|pair| pair[0] < pair[1]),
            "the proxy refusal backoff grows: {PROXY_REFUSAL_BACKOFF:?}"
        );
        let delays = (1..MAX_PROXY_REFUSALS)
            .map(proxy_refusal_delay)
            .collect::<Vec<_>>();
        assert_eq!(
            delays,
            PROXY_REFUSAL_BACKOFF.to_vec(),
            "the retry delays use the production schedule directly: {delays:?}"
        );
    }

    /// Only a 401 says the credential is dead. A 403 is a proxy or Host policy
    /// answer, so it must never be classified as a credential refusal.
    #[test]
    fn only_a_401_is_a_credential_refusal() {
        use tokio_tungstenite::tungstenite;

        let refused = |status| {
            let response = tungstenite::http::Response::builder()
                .status(status)
                .body(None)
                .unwrap();
            anyhow::Error::new(tungstenite::Error::Http(Box::new(response)))
                .context("the upgrade failed")
        };
        assert!(super::channel::refused_credential(&refused(401)));
        assert!(!super::channel::refused_by_proxy(&refused(401)));
        assert!(!super::channel::refused_credential(&refused(403)));
        assert!(super::channel::refused_by_proxy(&refused(403)));
    }

    /// A mock Space's side of one channel.
    type TestStream = WebSocketStream<TcpStream>;

    fn space_config(address: SocketAddr, workspace: PathBuf) -> super::Config {
        super::Config {
            space_key: format!("http://{address}"),
            space_url: format!("http://{address}"),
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

    /// Accepts one TCP connection and completes the WebSocket upgrade.
    async fn upgrade(listener: &TcpListener) -> TestStream {
        let (stream, _) = listener
            .accept()
            .await
            .expect("the daemon dials the mock Space");
        tokio_tungstenite::accept_async(stream)
            .await
            .expect("the daemon's upgrade completes")
    }

    /// Reads the next text frame from a channel.
    async fn next_text(socket: &mut TestStream) -> String {
        loop {
            match socket
                .next()
                .await
                .expect("the channel stays open")
                .expect("a valid frame")
            {
                Message::Text(text) => return text.to_string(),
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
                Message::Close(_) => panic!("the channel closed before a frame arrived"),
                Message::Binary(_) => panic!("the channel sent a binary frame"),
            }
        }
    }

    /// Sends one frame to the daemon.
    async fn send_host(socket: &mut TestStream, frame: &HostFrame) {
        socket
            .send(Message::Text(
                serde_json::to_string(frame).expect("a host frame").into(),
            ))
            .await
            .expect("the host frame is sent");
    }

    /// Reads the daemon's greeting and acknowledges it.
    async fn greet(socket: &mut TestStream) {
        let greeting = next_text(socket).await;
        match serde_json::from_str::<DeviceFrame>(&greeting).expect("a device frame") {
            DeviceFrame::Hello { .. } => {}
            other => panic!("expected the daemon's Hello, got {other:?}"),
        }
        send_host(socket, &legacy_welcome()).await;
    }

    /// The bare greeting acknowledgement an older Space sends, which means a
    /// full working channel.
    fn legacy_welcome() -> HostFrame {
        HostFrame::Welcome {
            mode: None,
            space_version: None,
            space_build_id: None,
            space_channel_version: None,
            min_channel_version: None,
            negotiated_channel_version: None,
            capabilities: Vec::new(),
        }
    }

    /// A version 28 Space's `update_only` greeting acknowledgement.
    fn update_only_welcome() -> HostFrame {
        HostFrame::Welcome {
            mode: Some(neha_computer::channel::ChannelMode::UpdateOnly),
            space_version: Some(neha::build_info::APP_VERSION.to_owned()),
            space_build_id: neha::build_info::build_id().map(str::to_owned),
            space_channel_version: Some(neha_computer::channel::CHANNEL_VERSION),
            min_channel_version: Some(neha_computer::channel::MIN_CHANNEL_VERSION),
            negotiated_channel_version: Some(neha_computer::channel::CHANNEL_VERSION),
            capabilities: crate::ChannelCapabilities::space_advertised(),
        }
    }

    /// Reads until the reader answers a Ping, proving the channel is serving
    /// and its reader is watching for a stop.
    async fn serve_until_pong(socket: &mut TestStream) {
        send_host(socket, &HostFrame::Ping).await;
        loop {
            let text = next_text(socket).await;
            match serde_json::from_str::<DeviceFrame>(&text).expect("a device frame") {
                DeviceFrame::Pong => return,
                DeviceFrame::ProcessSync { .. } | DeviceFrame::Permissions { .. } => {}
                other => panic!("unexpected frame while waiting for Pong: {other:?}"),
            }
        }
    }

    /// Greets the daemon, proves the channel is serving, and returns the
    /// socket so a test holds the connection open until it stops the daemon.
    async fn accept_and_serve(listener: &TcpListener) -> TestStream {
        let mut socket = upgrade(listener).await;
        greet(&mut socket).await;
        serve_until_pong(&mut socket).await;
        socket
    }

    /// Keeps a mock Space socket responsive while the test requests daemon
    /// shutdown.
    async fn keep_channel_alive(mut socket: TestStream) {
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let ping = serde_json::to_string(&HostFrame::Ping).expect("a Ping frame");
            if socket.send(Message::Text(ping.into())).await.is_err() {
                break;
            }
            loop {
                match socket.next().await {
                    Some(Ok(Message::Text(_))) => break,
                    Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                    _ => {
                        std::future::pending::<()>().await;
                    }
                }
            }
        }
        std::future::pending::<()>().await;
    }

    /// Waits for the daemon's next reconnect backoff sleep on `clock`, asserts
    /// that its duration matches `[expected_base, expected_base + 250ms)`, and
    /// advances the clock to wake the reconnect immediately.
    async fn advance_reconnect_backoff(
        clock: &ManualClock,
        expected_registration: u64,
        expected_base: Duration,
    ) {
        tokio::time::timeout(
            Duration::from_secs(5),
            clock.wait_for_registrations(expected_registration),
        )
        .await
        .expect("the daemon armed its reconnect backoff sleep");
        let now = clock.monotonic_now();
        let deadline = clock
            .next_monotonic_deadline()
            .expect("the reconnect backoff sleep has a monotonic deadline");
        let wait = deadline.saturating_duration_since(now);
        assert!(
            wait >= expected_base && wait < expected_base + Duration::from_millis(250),
            "expected reconnect delay in [{expected_base:?}, {:?}), got {wait:?}",
            expected_base + Duration::from_millis(250),
        );
        clock.advance(wait);
    }

    /// Serves one Space in tests with an injected clock, timings, and optional
    /// isolated Computer home directory (never mutating process env vars).
    async fn serve_space_for_test(
        config: super::Config,
        worker: bool,
        stopped: watch::Receiver<bool>,
        clock: Arc<ManualClock>,
        timings: ChannelTimings,
        computer_home: Option<PathBuf>,
    ) -> anyhow::Result<()> {
        super::serve_space_with_options(
            config,
            worker,
            Vec::new(),
            Vec::new(),
            stopped,
            None,
            None,
            Arc::new(super::work::WorkTracker::default()),
            ServeSpaceOptions {
                clock,
                timings,
                computer_home,
                desktop_managed: None,
                desktop_inbound: None,
                desktop_power: None,
            },
        )
        .await
    }

    /// Answers one WebSocket upgrade with an HTTP refusal.
    async fn refuse(mut stream: TcpStream, status: u16) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let mut request = Vec::new();
        let mut chunk = [0_u8; 512];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = stream
                .read(&mut chunk)
                .await
                .expect("the daemon sends its upgrade request");
            if read == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..read]);
        }
        let reason = match status {
            401 => "Unauthorized",
            403 => "Forbidden",
            _ => "Refused",
        };
        let response =
            format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        stream
            .write_all(response.as_bytes())
            .await
            .expect("the refusal is written");
        let _ = stream.shutdown().await;
    }

    /// Whether a daemon task ended because the test asked it to stop.
    fn assert_normal_stop(outcome: anyhow::Result<()>) {
        match outcome {
            Ok(()) => {}
            Err(error) if super::stopped_by_request(&error) => {}
            Err(error) => panic!("a requested stop must end normally: {error:#}"),
        }
    }

    /// A proxy may refuse a channel while it reloads; transient 403s are
    /// retried through the whole window, and a channel that got through resets
    /// the refusal streak so earlier refusals plus one later do not add up to
    /// the fatal count.
    async fn transient_proxy_refusals_recover(worker: bool) {
        let home = (!worker).then(|| tempfile::tempdir().unwrap());
        let computer_home = home.as_ref().map(|dir| dir.path().to_path_buf());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let (stop, stopped) = watch::channel(false);
        let (connected_tx, connected_rx) = oneshot::channel();
        let clock = Arc::new(ManualClock::default());
        let mock = tokio::spawn(async move {
            // One short of the fatal count: every retry of the window is
            // tolerated and the next attempt must be allowed through.
            for _ in 0..(MAX_PROXY_REFUSALS - 1) {
                let (stream, _) = listener.accept().await.unwrap();
                refuse(stream, 403).await;
            }
            // A served channel proves the Space accepted this Computer and
            // clears the refusal streak before it drops.
            let served = accept_and_serve(&listener).await;
            drop(served);
            let (stream, _) = listener.accept().await.unwrap();
            refuse(stream, 403).await;
            let socket = accept_and_serve(&listener).await;
            let _ = connected_tx.send(());
            keep_channel_alive(socket).await;
        });
        let daemon = tokio::spawn({
            let clock = Arc::clone(&clock);
            async move {
                serve_space_for_test(
                    config,
                    worker,
                    stopped,
                    clock,
                    ChannelTimings::default(),
                    computer_home,
                )
                .await
            }
        });

        // Drive the exact production 403 backoff schedule (2s, 5s, 10s, 15s),
        // then the ordinary 1s reconnect after the served channel drops, then
        // the reset first 403 delay (2s) before the final healthy connect.
        let mut reg = 0_u64;
        for expected in PROXY_REFUSAL_BACKOFF {
            reg += 1;
            advance_reconnect_backoff(&clock, reg, expected).await;
        }
        reg += 1;
        advance_reconnect_backoff(&clock, reg, RECONNECT_MIN).await;
        reg += 1;
        advance_reconnect_backoff(&clock, reg, PROXY_REFUSAL_BACKOFF[0]).await;

        tokio::time::timeout(Duration::from_secs(10), connected_rx)
            .await
            .expect("the daemon retries transient 403s and reconnects")
            .expect("the mock Space keeps serving");
        stop.send_replace(true);
        let outcome = tokio::time::timeout(Duration::from_secs(10), daemon)
            .await
            .expect("the daemon stops")
            .expect("the daemon task ends");
        assert_normal_stop(outcome);
        mock.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn transient_proxy_refusals_reconnect_and_reset_after_a_served_channel() {
        transient_proxy_refusals_recover(true).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_local_computer_recovers_from_transient_proxy_refusals_within_the_window() {
        transient_proxy_refusals_recover(false).await;
    }

    /// A persistent proxy refusal is a policy misconfiguration once its retry
    /// window is spent, so the daemon ends its retry loop instead of hammering
    /// a refusing proxy. It reports a proxy failure, never a revoked credential.
    #[tokio::test(flavor = "multi_thread")]
    async fn persistent_proxy_refusals_end_the_daemon_after_the_window() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let attempts = Arc::new(AtomicUsize::new(0));
        let mock = tokio::spawn({
            let attempts = Arc::clone(&attempts);
            async move {
                loop {
                    let (stream, _) = listener.accept().await.unwrap();
                    attempts.fetch_add(1, Ordering::SeqCst);
                    refuse(stream, 403).await;
                }
            }
        });
        let (_stop, stopped) = watch::channel(false);
        let clock = Arc::new(ManualClock::default());
        let daemon = tokio::spawn({
            let clock = Arc::clone(&clock);
            async move {
                serve_space_for_test(
                    config,
                    true,
                    stopped,
                    clock,
                    ChannelTimings::default(),
                    None,
                )
                .await
            }
        });

        for (index, expected) in PROXY_REFUSAL_BACKOFF.into_iter().enumerate() {
            advance_reconnect_backoff(&clock, (index + 1) as u64, expected).await;
        }

        let error = tokio::time::timeout(Duration::from_secs(10), daemon)
            .await
            .expect("persistent proxy refusals end the retry loop")
            .expect("the daemon task ends")
            .expect_err("a persistent proxy refusal is not retried forever");
        assert!(super::channel::refused_by_proxy(&error), "{error:#}");
        assert!(
            !super::channel::refused_credential(&error),
            "a 403 is not a revoked credential: {error:#}"
        );
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            MAX_PROXY_REFUSALS as usize,
            "the daemon tries a proxy refusal through its whole window, no more"
        );
        mock.abort();
    }

    /// A 401 is a dead credential: pairing again is required, so retrying
    /// cannot succeed and the daemon ends at once.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_credential_refusal_ends_the_daemon_immediately() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let attempts = Arc::new(AtomicUsize::new(0));
        let mock = tokio::spawn({
            let attempts = Arc::clone(&attempts);
            async move {
                let (stream, _) = listener.accept().await.unwrap();
                attempts.fetch_add(1, Ordering::SeqCst);
                refuse(stream, 401).await;
                // A daemon that wrongly retried would dial again.
                let _ = listener.accept().await;
            }
        });
        let (_stop, stopped) = watch::channel(false);
        let clock = Arc::new(ManualClock::default());

        let error = tokio::time::timeout(
            Duration::from_secs(5),
            serve_space_for_test(
                config,
                true,
                stopped,
                Arc::clone(&clock),
                ChannelTimings::default(),
                None,
            ),
        )
        .await
        .expect("a credential refusal ends the retry loop")
        .expect_err("a refused credential is not retried");
        assert!(super::channel::refused_credential(&error), "{error:#}");
        assert!(!super::channel::refused_by_proxy(&error), "{error:#}");
        assert_eq!(attempts.load(Ordering::SeqCst), 1, "a 401 is not retried");
        assert_eq!(clock.registrations(), 0, "a 401 never arms a backoff sleep");
        mock.abort();
    }

    /// A channel whose Space stopped sending is half-open: the reader times
    /// out, drops the socket, and the daemon reconnects with a fresh channel.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_channel_is_closed_and_reconnected() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let (stop, stopped) = watch::channel(false);
        let (connected_tx, connected_rx) = oneshot::channel();
        let clock = Arc::new(ManualClock::default());
        let mock = tokio::spawn(async move {
            let mut first = upgrade(&listener).await;
            greet(&mut first).await;
            // The channel's first frame proves it entered serve_channel before
            // the Space goes silent.
            let sync = next_text(&mut first).await;
            assert!(
                matches!(
                    serde_json::from_str::<DeviceFrame>(&sync).unwrap(),
                    DeviceFrame::ProcessSync { .. }
                ),
                "the channel announces its sessions first"
            );
            // No Ping is ever sent again. The daemon must time the channel out
            // and drop this socket.
            while first.next().await.is_some_and(|message| message.is_ok()) {}

            let second = accept_and_serve(&listener).await;
            let _ = connected_tx.send(());
            keep_channel_alive(second).await;
        });
        let timings = ChannelTimings {
            silent_read_timeout: Duration::from_millis(300),
            ..ChannelTimings::default()
        };
        let daemon = tokio::spawn({
            let clock = Arc::clone(&clock);
            async move { serve_space_for_test(config, true, stopped, clock, timings, None).await }
        });

        advance_reconnect_backoff(&clock, 1, RECONNECT_MIN).await;

        tokio::time::timeout(Duration::from_secs(10), connected_rx)
            .await
            .expect("the daemon times out a silent channel and reconnects")
            .expect("the mock Space keeps serving");
        stop.send_replace(true);
        let outcome = tokio::time::timeout(Duration::from_secs(5), daemon)
            .await
            .expect("the daemon stops")
            .expect("the daemon task ends");
        assert_normal_stop(outcome);
        mock.abort();
    }

    /// A TCP connection whose upgrade is never answered is retried after the
    /// handshake deadline instead of hanging the channel forever.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_handshake_blackhole_times_out_and_reconnects() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let (stop, stopped) = watch::channel(false);
        let (connected_tx, connected_rx) = oneshot::channel();
        let clock = Arc::new(ManualClock::default());
        let mock = tokio::spawn(async move {
            // The first connection is accepted and never answered.
            let blackhole = listener.accept().await.unwrap().0;
            let mut socket = upgrade(&listener).await;
            drop(blackhole);
            greet(&mut socket).await;
            serve_until_pong(&mut socket).await;
            let _ = connected_tx.send(());
            keep_channel_alive(socket).await;
        });
        let timings = ChannelTimings {
            connect_timeout: Duration::from_millis(200),
            ..ChannelTimings::default()
        };
        let daemon = tokio::spawn({
            let clock = Arc::clone(&clock);
            async move { serve_space_for_test(config, true, stopped, clock, timings, None).await }
        });

        advance_reconnect_backoff(&clock, 1, RECONNECT_MIN).await;

        tokio::time::timeout(Duration::from_secs(5), connected_rx)
            .await
            .expect("the daemon times out the blackholed handshake and reconnects")
            .expect("the mock Space keeps serving");
        stop.send_replace(true);
        let outcome = tokio::time::timeout(Duration::from_secs(5), daemon)
            .await
            .expect("the daemon stops")
            .expect("the daemon task ends");
        assert_normal_stop(outcome);
        mock.abort();
    }

    #[test]
    fn version_refusals_and_maintenance_use_the_five_minute_backoff() {
        assert_eq!(VERSION_REJECTION_BACKOFF, Duration::from_secs(300));

        let rejected: anyhow::Error = super::channel::VersionRejected {
            reason: "space_outdated",
            detail: "the Space is older than this Computer".to_owned(),
            space_version: Some("2026.12.1".to_owned()),
            space_channel_version: Some(30),
            min_channel_version: Some(27),
        }
        .into();
        assert_eq!(
            super::channel::version_rejection_reason(&rejected),
            Some("space_outdated")
        );
        assert!(!super::channel::maintenance_ended(&rejected));

        let maintenance: anyhow::Error = super::channel::UpdateRequired {
            detail: "the maintenance channel ended".to_owned(),
        }
        .into();
        assert!(super::channel::maintenance_ended(&maintenance));
        assert_eq!(super::channel::version_rejection_reason(&maintenance), None);

        let ordinary = anyhow::anyhow!("the Space could not be reached");
        assert_eq!(super::channel::version_rejection_reason(&ordinary), None);
        assert!(!super::channel::maintenance_ended(&ordinary));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_reconnect_greets_with_the_latest_desktop_power_state() {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let (stop, stopped) = watch::channel(false);
        let (dropped_tx, dropped_rx) = oneshot::channel();
        let (connected_tx, connected_rx) = oneshot::channel();
        let clock = Arc::new(ManualClock::default());
        let power = super::DesktopPowerCell::new(Some(DesktopPowerState::default()));
        let mock_power = power.clone();
        let mock = tokio::spawn(async move {
            let mut first = upgrade(&listener).await;
            let DeviceFrame::Hello { desktop_power, .. } =
                serde_json::from_str::<DeviceFrame>(&next_text(&mut first).await)
                    .expect("a device Hello")
            else {
                panic!("the daemon greets with a Hello");
            };
            assert_eq!(desktop_power, Some(DesktopPowerState::default()));
            send_host(&mut first, &legacy_welcome()).await;
            drop(first);
            // The stdin reader records the switch while no channel is subscribed.
            mock_power.observe(&super::DesktopInboundEvent::DesktopPower {
                keep_awake: true,
                prevent_auto_lock: true,
            });
            let _ = dropped_tx.send(());
            let mut second = upgrade(&listener).await;
            let DeviceFrame::Hello { desktop_power, .. } =
                serde_json::from_str::<DeviceFrame>(&next_text(&mut second).await)
                    .expect("a device Hello")
            else {
                panic!("the daemon greets with a Hello");
            };
            assert_eq!(
                desktop_power,
                Some(DesktopPowerState {
                    keep_awake: true,
                    prevent_auto_lock: true,
                })
            );
            send_host(&mut second, &legacy_welcome()).await;
            let _ = connected_tx.send(());
            keep_channel_alive(second).await;
        });
        let (inbound, inbound_rx) = broadcast::channel(8);
        drop(inbound_rx);
        let daemon = tokio::spawn({
            let clock = Arc::clone(&clock);
            let home_path = home.path().to_path_buf();
            async move {
                super::serve_space_with_options(
                    config,
                    false,
                    Vec::new(),
                    Vec::new(),
                    stopped,
                    None,
                    None,
                    Arc::new(super::work::WorkTracker::default()),
                    ServeSpaceOptions {
                        clock,
                        timings: ChannelTimings::default(),
                        computer_home: Some(home_path),
                        desktop_managed: Some(true),
                        desktop_inbound: Some(inbound),
                        desktop_power: Some(power),
                    },
                )
                .await
            }
        });

        tokio::time::timeout(Duration::from_secs(5), dropped_rx)
            .await
            .expect("the first channel ends")
            .expect("the mock records the power fact");
        advance_reconnect_backoff(&clock, 1, RECONNECT_MIN).await;

        tokio::time::timeout(Duration::from_secs(5), connected_rx)
            .await
            .expect("the daemon reconnects")
            .expect("the mock Space keeps serving");
        stop.send_replace(true);
        let outcome = tokio::time::timeout(Duration::from_secs(5), daemon)
            .await
            .expect("the daemon stops")
            .expect("the daemon task ends");
        assert_normal_stop(outcome);
        mock.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_update_only_greeting_answers_pings_and_reconnects() {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let (stop, stopped) = watch::channel(false);
        let (connected_tx, connected_rx) = oneshot::channel();
        let clock = Arc::new(ManualClock::default());
        let mock = tokio::spawn(async move {
            let mut first = upgrade(&listener).await;
            let greeting = next_text(&mut first).await;
            let DeviceFrame::Hello {
                version,
                min_version,
                app_version,
                build_id,
                target_triple,
                update_capability,
                capabilities,
                max_background_processes,
                max_background_processes_pinned,
                ..
            } = serde_json::from_str::<DeviceFrame>(&greeting).expect("a device Hello")
            else {
                panic!("the daemon greets with a Hello");
            };
            assert_eq!(version, neha_computer::channel::CHANNEL_VERSION);
            assert_eq!(
                min_version,
                Some(neha_computer::channel::MIN_SPACE_CHANNEL_VERSION)
            );
            assert_eq!(capabilities, crate::ChannelCapabilities::advertised());
            assert_eq!(
                max_background_processes,
                Some(neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER)
            );
            assert_eq!(max_background_processes_pinned, Some(false));
            assert_eq!(app_version.as_deref(), Some(neha::build_info::APP_VERSION));
            assert_eq!(build_id, neha::build_info::build_id().map(str::to_owned));
            assert_eq!(target_triple.as_deref(), Some(env!("NEHA_TARGET_TRIPLE")));
            assert!(
                update_capability.is_some(),
                "a Local daemon reports how it can receive an update"
            );
            send_host(&mut first, &update_only_welcome()).await;
            // The maintenance channel answers the Space's heartbeat.
            send_host(&mut first, &HostFrame::Ping).await;
            match serde_json::from_str::<DeviceFrame>(&next_text(&mut first).await)
                .expect("a device frame")
            {
                DeviceFrame::Pong => {}
                other => panic!("expected Pong on the maintenance channel, got {other:?}"),
            }
            // Ending the maintenance channel must return to the Space at the
            // wide backoff pace and not enter the working frame loop first.
            drop(first);
            let second = accept_and_serve(&listener).await;
            let _ = connected_tx.send(());
            keep_channel_alive(second).await;
        });
        let daemon = tokio::spawn({
            let clock = Arc::clone(&clock);
            let home_path = home.path().to_path_buf();
            async move {
                serve_space_for_test(
                    config,
                    false,
                    stopped,
                    clock,
                    ChannelTimings::default(),
                    Some(home_path),
                )
                .await
            }
        });

        advance_reconnect_backoff(&clock, 1, VERSION_REJECTION_BACKOFF).await;

        tokio::time::timeout(Duration::from_secs(5), connected_rx)
            .await
            .expect("the daemon reconnects after the maintenance channel closes")
            .expect("the mock Space keeps serving");
        stop.send_replace(true);
        let outcome = tokio::time::timeout(Duration::from_secs(5), daemon)
            .await
            .expect("the daemon stops")
            .expect("the daemon task ends");
        assert_normal_stop(outcome);
        mock.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_hello_rejected_greeting_is_retried_at_the_wide_backoff() {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let (stop, stopped) = watch::channel(false);
        let (connected_tx, connected_rx) = oneshot::channel();
        let clock = Arc::new(ManualClock::default());
        let mock = tokio::spawn(async move {
            let mut first = upgrade(&listener).await;
            let _hello = next_text(&mut first).await;
            send_host(
                &mut first,
                &HostFrame::HelloRejected {
                    reason: neha_computer::channel::HelloRejectReason::VersionMismatch,
                    space_version: "2026.12.1".to_owned(),
                    space_channel_version: 28,
                    min_channel_version: 27,
                },
            )
            .await;
            drop(first);
            let second = accept_and_serve(&listener).await;
            let _ = connected_tx.send(());
            keep_channel_alive(second).await;
        });
        let daemon = tokio::spawn({
            let clock = Arc::clone(&clock);
            let home_path = home.path().to_path_buf();
            async move {
                serve_space_for_test(
                    config,
                    false,
                    stopped,
                    clock,
                    ChannelTimings::default(),
                    Some(home_path),
                )
                .await
            }
        });

        advance_reconnect_backoff(&clock, 1, VERSION_REJECTION_BACKOFF).await;

        tokio::time::timeout(Duration::from_secs(5), connected_rx)
            .await
            .expect("the daemon retries after a structured version refusal")
            .expect("the mock Space keeps serving");
        stop.send_replace(true);
        let outcome = tokio::time::timeout(Duration::from_secs(5), daemon)
            .await
            .expect("the daemon stops")
            .expect("the daemon task ends");
        assert_normal_stop(outcome);
        mock.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_local_daemon_falls_back_once_when_an_older_space_rejects_a_newer_channel() {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let (stop, stopped) = watch::channel(false);
        let (connected_tx, connected_rx) = oneshot::channel();
        let mock = tokio::spawn(async move {
            // Simulate a legacy v30 Space that rejects version 31 with
            // `SpaceOutdated`, then accepts the daemon's immediate v30 retry.
            let mut first = upgrade(&listener).await;
            let DeviceFrame::Hello {
                version: first_version,
                min_version: first_min,
                ..
            } = serde_json::from_str::<DeviceFrame>(&next_text(&mut first).await)
                .expect("first Hello")
            else {
                panic!("expected Hello");
            };
            assert_eq!(first_version, neha_computer::channel::CHANNEL_VERSION);
            assert_eq!(
                first_min,
                Some(neha_computer::channel::MIN_SPACE_CHANNEL_VERSION)
            );
            send_host(
                &mut first,
                &HostFrame::HelloRejected {
                    reason: neha_computer::channel::HelloRejectReason::SpaceOutdated,
                    space_version: "2026.12.1".to_owned(),
                    space_channel_version: 30,
                    min_channel_version: 27,
                },
            )
            .await;
            drop(first);

            let mut second = upgrade(&listener).await;
            let DeviceFrame::Hello {
                version: second_version,
                ..
            } = serde_json::from_str::<DeviceFrame>(&next_text(&mut second).await)
                .expect("fallback Hello")
            else {
                panic!("expected fallback Hello");
            };
            assert_eq!(second_version, 30);
            send_host(
                &mut second,
                &HostFrame::Welcome {
                    mode: Some(neha_computer::channel::ChannelMode::Full),
                    space_version: Some("2026.12.1".to_owned()),
                    space_build_id: Some("legacy-qa".to_owned()),
                    space_channel_version: Some(30),
                    min_channel_version: Some(27),
                    negotiated_channel_version: None,
                    capabilities: Vec::new(),
                },
            )
            .await;
            serve_until_pong(&mut second).await;
            let _ = connected_tx.send(());
            keep_channel_alive(second).await;
        });
        let daemon = tokio::spawn({
            let home_path = home.path().to_path_buf();
            async move {
                serve_space_for_test(
                    config,
                    false,
                    stopped,
                    Arc::new(ManualClock::default()),
                    ChannelTimings::default(),
                    Some(home_path),
                )
                .await
            }
        });

        tokio::time::timeout(Duration::from_secs(5), connected_rx)
            .await
            .expect("the daemon negotiates down and connects to the legacy v30 Space")
            .expect("the mock Space keeps serving");
        stop.send_replace(true);
        let outcome = tokio::time::timeout(Duration::from_secs(5), daemon)
            .await
            .expect("the daemon stops")
            .expect("the daemon task ends");
        assert_normal_stop(outcome);
        mock.abort();
    }

    /// An `ApplyUpdate` frame with every optional field absent.
    fn apply_update(request_id: &str, manifest_path: &str) -> HostFrame {
        HostFrame::ApplyUpdate {
            request_id: request_id.to_owned(),
            target_version: "2027.1.1".to_owned(),
            target_build_id: None,
            manifest_path: manifest_path.to_owned(),
            expected_sha256: None,
            desktop_feed_ticket: None,
            install_when_ready: false,
        }
    }

    /// Reads frames until the update `request_id` reaches a terminal stage,
    /// remembering whether a heartbeat was answered along the way.
    async fn update_outcome(
        socket: &mut TestStream,
        request_id: &str,
    ) -> (crate::UpdateStage, String, bool) {
        let mut pong = false;
        loop {
            let text = next_text(socket).await;
            match serde_json::from_str::<DeviceFrame>(&text).expect("a device frame") {
                DeviceFrame::UpdateProgress {
                    request_id: id,
                    stage,
                    message,
                    ..
                } if id == request_id => {
                    if stage.is_terminal() {
                        let message = message.unwrap_or_default();
                        assert!(
                            !message.contains("machine-token"),
                            "a report never carries the token: {message}"
                        );
                        return (stage, message, pong);
                    }
                }
                DeviceFrame::Pong => pong = true,
                DeviceFrame::ProcessSync { .. } | DeviceFrame::Permissions { .. } => {}
                other => panic!("unexpected frame while the update runs: {other:?}"),
            }
        }
    }

    /// A full channel serves an update beside its action queue: the request
    /// is acknowledged with `Queued`, refused honestly by a development
    /// build, and heartbeats keep flowing the whole time.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_channel_serves_an_update_beside_its_heartbeats() {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let (stop, stopped) = watch::channel(false);
        let (done_tx, done_rx) = oneshot::channel();
        let mock = tokio::spawn(async move {
            let mut socket = upgrade(&listener).await;
            greet(&mut socket).await;
            let _sync = next_text(&mut socket).await;
            send_host(&mut socket, &HostFrame::Ping).await;
            send_host(
                &mut socket,
                &apply_update("update-1", "/api/computer/update/manifest"),
            )
            .await;
            let (stage, message, pong) = update_outcome(&mut socket, "update-1").await;
            assert!(pong, "the heartbeat was answered while the update ran");
            assert_eq!(stage, crate::UpdateStage::Failed);
            assert!(
                message.contains("cannot update itself"),
                "a development build says why: {message}"
            );
            // A request whose manifest path leaves the origin is refused
            // before anything is requested, and the channel keeps serving.
            send_host(
                &mut socket,
                &apply_update("update-2", "https://evil.example/manifest.json"),
            )
            .await;
            let (stage, message, _) = update_outcome(&mut socket, "update-2").await;
            assert_eq!(stage, crate::UpdateStage::Failed);
            assert!(message.contains("same-origin"), "{message}");
            let _ = done_tx.send(());
            keep_channel_alive(socket).await;
        });
        let daemon = tokio::spawn({
            let home_path = home.path().to_path_buf();
            async move {
                serve_space_for_test(
                    config,
                    false,
                    stopped,
                    Arc::new(ManualClock::default()),
                    ChannelTimings::default(),
                    Some(home_path),
                )
                .await
            }
        });

        tokio::time::timeout(Duration::from_secs(10), done_rx)
            .await
            .expect("the full channel answers an update request")
            .expect("the mock Space keeps serving");
        stop.send_replace(true);
        let outcome = tokio::time::timeout(Duration::from_secs(5), daemon)
            .await
            .expect("the daemon stops")
            .expect("the daemon task ends");
        assert_normal_stop(outcome);
        mock.abort();
    }

    /// The `update_only` maintenance channel answers an update request and
    /// its heartbeats at the same time, then reconnects when it ends.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_maintenance_channel_serves_an_update_and_keeps_its_heartbeat() {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let (stop, stopped) = watch::channel(false);
        let (connected_tx, connected_rx) = oneshot::channel();
        let clock = Arc::new(ManualClock::default());
        let mock = tokio::spawn(async move {
            let mut first = upgrade(&listener).await;
            let _hello = next_text(&mut first).await;
            send_host(&mut first, &update_only_welcome()).await;
            send_host(&mut first, &HostFrame::Ping).await;
            send_host(
                &mut first,
                &apply_update("update-1", "https://evil.example/manifest.json"),
            )
            .await;
            let (stage, message, pong) = update_outcome(&mut first, "update-1").await;
            assert!(
                pong,
                "the maintenance channel answered its heartbeat beside the update"
            );
            assert_eq!(stage, crate::UpdateStage::Failed);
            assert!(message.contains("same-origin"), "{message}");
            // Ending the maintenance channel is retried at the wide pace.
            drop(first);
            let second = accept_and_serve(&listener).await;
            let _ = connected_tx.send(());
            keep_channel_alive(second).await;
        });
        let daemon = tokio::spawn({
            let clock = Arc::clone(&clock);
            let home_path = home.path().to_path_buf();
            async move {
                serve_space_for_test(
                    config,
                    false,
                    stopped,
                    clock,
                    ChannelTimings::default(),
                    Some(home_path),
                )
                .await
            }
        });

        advance_reconnect_backoff(&clock, 1, VERSION_REJECTION_BACKOFF).await;

        tokio::time::timeout(Duration::from_secs(5), connected_rx)
            .await
            .expect("the daemon reconnects after the maintenance channel closes")
            .expect("the mock Space keeps serving");
        stop.send_replace(true);
        let outcome = tokio::time::timeout(Duration::from_secs(5), daemon)
            .await
            .expect("the daemon stops")
            .expect("the daemon task ends");
        assert_normal_stop(outcome);
        mock.abort();
    }

    /// The `update_only` maintenance channel forwards a Desktop shell's
    /// remote-install progress and flushes `Restarting`, exactly like a
    /// working channel.
    #[tokio::test(flavor = "multi_thread")]
    async fn desktop_remote_install_works_on_maintenance_channel() {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let (stop, stopped) = watch::channel(false);
        let (done_tx, done_rx) = oneshot::channel();
        let (inbound_tx, _) = broadcast::channel(64);
        let mock_inbound = inbound_tx.clone();
        let mock = tokio::spawn(async move {
            let mut socket = upgrade(&listener).await;
            let greeting = next_text(&mut socket).await;
            let DeviceFrame::Hello { capabilities, .. } =
                serde_json::from_str(&greeting).expect("a device Hello")
            else {
                panic!("the daemon greets with a Hello");
            };
            assert!(
                capabilities.contains(&crate::DESKTOP_REMOTE_INSTALL_CAPABILITY.to_owned()),
                "a Desktop-managed daemon declares desktop_remote_install"
            );
            send_host(&mut socket, &update_only_welcome()).await;
            send_host(
                &mut socket,
                &HostFrame::ApplyUpdate {
                    request_id: "update-maintenance".to_owned(),
                    target_version: "2027.1.1".to_owned(),
                    target_build_id: None,
                    manifest_path: "/api/computer/update/manifest".to_owned(),
                    expected_sha256: Some("ab".repeat(32)),
                    desktop_feed_ticket: Some("ticket-1".to_owned()),
                    install_when_ready: true,
                },
            )
            .await;
            let mut stages = Vec::new();
            loop {
                let text = next_text(&mut socket).await;
                match serde_json::from_str::<DeviceFrame>(&text).expect("a device frame") {
                    DeviceFrame::UpdateProgress {
                        request_id,
                        stage,
                        progress_pct,
                        ..
                    } if request_id == "update-maintenance" => {
                        stages.push((stage, progress_pct));
                        if stage == crate::UpdateStage::Queued {
                            for (stage, progress_pct, message) in [
                                (
                                    crate::UpdateStage::Downloading,
                                    Some(60),
                                    Some("downloading"),
                                ),
                                (crate::UpdateStage::Verifying, None, None),
                                (crate::UpdateStage::Restarting, None, None),
                            ] {
                                mock_inbound
                                    .send(super::DesktopInboundEvent::DesktopUpdateProgress {
                                        request_id: "update-maintenance".to_owned(),
                                        stage,
                                        progress_pct,
                                        message: message.map(str::to_owned),
                                    })
                                    .expect("the maintenance channel listens for progress");
                            }
                        }
                        if stage == crate::UpdateStage::Restarting {
                            break;
                        }
                    }
                    DeviceFrame::Pong => {}
                    DeviceFrame::ProcessSync { .. } | DeviceFrame::Permissions { .. } => {}
                    other => panic!("unexpected frame on the maintenance channel: {other:?}"),
                }
            }
            assert_eq!(
                stages,
                vec![
                    (crate::UpdateStage::Queued, None),
                    (crate::UpdateStage::Downloading, Some(60)),
                    (crate::UpdateStage::Verifying, None),
                    (crate::UpdateStage::Restarting, None),
                ],
                "the maintenance channel forwards every Desktop shell stage"
            );
            let _ = done_tx.send(());
            keep_channel_alive(socket).await;
        });
        let daemon = tokio::spawn({
            let home_path = home.path().to_path_buf();
            async move {
                super::serve_space_with_options(
                    config,
                    false,
                    Vec::new(),
                    Vec::new(),
                    stopped,
                    None,
                    None,
                    Arc::new(super::work::WorkTracker::default()),
                    ServeSpaceOptions {
                        clock: Arc::new(ManualClock::default()),
                        timings: ChannelTimings::default(),
                        computer_home: Some(home_path),
                        desktop_managed: Some(true),
                        desktop_inbound: Some(inbound_tx),
                        desktop_power: None,
                    },
                )
                .await
            }
        });
        tokio::time::timeout(Duration::from_secs(10), done_rx)
            .await
            .expect("the maintenance channel forwards the remote install")
            .expect("the mock Space keeps serving");
        stop.send_replace(true);
        let outcome = tokio::time::timeout(Duration::from_secs(5), daemon)
            .await
            .expect("the daemon stops")
            .expect("the daemon task ends");
        assert_normal_stop(outcome);
        mock.abort();
    }

    /// A staged update is settled on the connection that first acknowledges
    /// the greeting of the executable that starts next: the new one reports
    /// `Succeeded`, the restored previous one `RolledBack`, and both clear
    /// the record and the backup afterwards.
    #[cfg(unix)]
    async fn handshake_settles_with(rolled_back: bool, expected: crate::UpdateStage) {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = space_config(address, directory.path().to_path_buf());
        let space_key = config.space_key.clone();
        let backup = home.path().join("neha.prev");
        std::fs::write(&backup, b"previous executable").unwrap();
        super::update_pending::PendingUpdate {
            request_id: "update-7".to_owned(),
            space_key: space_key.clone(),
            from_version: "2026.12.1".to_owned(),
            to_version: "2027.1.1".to_owned(),
            target_build_id: None,
            backup_path: backup.clone(),
            ui_backup_path: None,
            started_at: None,
            rolled_back,
            from_sha256: None,
            to_sha256: None,
        }
        .write(home.path())
        .unwrap();
        let (stop, stopped) = watch::channel(false);
        let (done_tx, done_rx) = oneshot::channel();
        let mock = tokio::spawn(async move {
            let mut socket = upgrade(&listener).await;
            let _hello = next_text(&mut socket).await;
            send_host(&mut socket, &legacy_welcome()).await;
            // The report is the first frame after the acknowledgement, before
            // the session announcement.
            let text = next_text(&mut socket).await;
            match serde_json::from_str::<DeviceFrame>(&text).expect("a device frame") {
                DeviceFrame::UpdateProgress {
                    request_id,
                    stage,
                    message,
                    ..
                } => {
                    assert_eq!(request_id, "update-7");
                    assert_eq!(stage, expected);
                    assert!(message.is_none());
                }
                other => panic!("the update report comes first, got {other:?}"),
            }
            let _ = done_tx.send(());
            keep_channel_alive(socket).await;
        });
        let daemon = tokio::spawn({
            let home_path = home.path().to_path_buf();
            async move {
                serve_space_for_test(
                    config,
                    false,
                    stopped,
                    Arc::new(ManualClock::default()),
                    ChannelTimings::default(),
                    Some(home_path),
                )
                .await
            }
        });

        tokio::time::timeout(Duration::from_secs(5), done_rx)
            .await
            .expect("the daemon settles the pending update with its greeting")
            .expect("the mock Space keeps serving");
        stop.send_replace(true);
        let outcome = tokio::time::timeout(Duration::from_secs(5), daemon)
            .await
            .expect("the daemon stops")
            .expect("the daemon task ends");
        assert_normal_stop(outcome);
        mock.abort();
        assert_eq!(
            super::update_pending::PendingUpdate::read(home.path()).unwrap(),
            None,
            "the record is cleared once reported"
        );
        assert!(!backup.exists(), "the backup goes with the record");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_executable_reports_success_after_its_greeting() {
        handshake_settles_with(false, crate::UpdateStage::Succeeded).await;
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_restored_executable_reports_the_rollback_after_its_greeting() {
        handshake_settles_with(true, crate::UpdateStage::RolledBack).await;
    }

    /// A record another Space asked for is left alone by this Space's daemon,
    /// and a window that already ran out is rolled back before serving; a
    /// rollback that cannot restore the backup changes nothing on disk and
    /// becomes the failure the next greeting reports instead of a loop.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_handshake_reads_the_record_for_its_own_space_only() {
        let home = tempfile::tempdir().unwrap();
        let record = super::update_pending::PendingUpdate {
            request_id: "update-8".to_owned(),
            space_key: "http://127.0.0.1:7337".to_owned(),
            from_version: "2026.12.1".to_owned(),
            to_version: "2027.1.1".to_owned(),
            target_build_id: None,
            backup_path: home.path().join("missing.prev"),
            ui_backup_path: None,
            started_at: Some(1_000),
            rolled_back: false,
            from_sha256: None,
            to_sha256: None,
        };
        record.write(home.path()).unwrap();
        let exe = std::env::current_exe().unwrap();
        let other = super::channel::UpdateHandshake::load(
            home.path().to_path_buf(),
            "http://127.0.0.1:7338",
            &exe,
        )
        .unwrap();
        assert!(
            other.deadline().is_none(),
            "another Space's record is not this daemon's to settle"
        );

        // The window of this Space's record ran out long ago and the backup
        // is gone: the daemon keeps running and reports the failure.
        let own = super::channel::UpdateHandshake::load(
            home.path().to_path_buf(),
            "http://127.0.0.1:7337",
            &exe,
        )
        .unwrap();
        assert!(
            own.deadline().is_none(),
            "a failed rollback has no window left to wait for"
        );
        let stored = super::update_pending::PendingUpdate::read(home.path())
            .unwrap()
            .unwrap();
        assert!(
            !stored.rolled_back,
            "a restore that failed is not a rollback: the record is unchanged"
        );
        assert_eq!(stored, record, "nothing on disk changed");
    }
}
