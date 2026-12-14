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
//! The `daemon` feature keeps this module out of `neha-loop`, which only needs
//! the runtime seam, and out of a Space build, which never connects out over a
//! Computer channel.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use rand::RngExt as _;

use crate::ProcessManager;
use crate::local::ReadIsolation;
use crate::resident::Runtimes;
use crate::signals;

pub mod bot;
pub mod channel;
mod config;
pub mod diag;
pub mod egress;
mod process;
pub mod screen;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

pub use channel::{connect_websocket, http_status, refused_by_proxy, refused_credential};
pub use config::{
    Config, config_directory, config_directory_from, is_loopback_host, is_loopback_space_url,
    localhost_subdomain_target, normalized_any_space_url, normalized_space_url,
    normalized_worker_url, resolve_localhost_subdomain, space_key_for, space_key_of,
    standard_config_directory, usable_workspace,
};
pub use screen::{MachineControl, MachineControls};

/// The shared context for a request that could not reach its Space.
pub const SPACE_UNREACHABLE: &str = "the Space could not be reached";

/// How long the daemon waits before it reconnects to its Space.
/// The first retry delay after a channel that never acknowledged.
const RECONNECT_MIN: Duration = Duration::from_secs(1);

/// The longest retry delay; a Space that stays away is retried at this pace.
const RECONNECT_MAX: Duration = Duration::from_secs(60);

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
        unreachable >= crate::local::HOSTED_BACKGROUND_MAX_TTL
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

/// Runs this container as one Hosted Computer's worker.
///
/// The container is the sandbox. The worker takes its identity, token, Space
/// origin, and Workspace mount from the container environment, serves the
/// Computer channel, and starts no nested bubblewrap.
pub async fn worker() -> Result<()> {
    let config = Config::from_worker_env()?;
    println!("Hosted Computer worker {} is starting.", config.computer);
    println!("Workspace root: {}", config.workspace.display());
    let (stop_tx, stopped) = tokio::sync::watch::channel(false);
    let mut shutdown = signals::Stop::install().context("cannot listen for a stop signal")?;
    let serving = serve_space(
        config,
        true,
        Vec::new(),
        Vec::new(),
        ReadIsolation::none(),
        stopped,
        None,
    );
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
    isolation: ReadIsolation,
    mut stopped: tokio::sync::watch::Receiver<bool>,
    machine: Option<MachineControls>,
) -> Result<()> {
    // Refuse a saved Space URL this build cannot serve before opening
    // anything: a Local Computer keeps the origin it paired with (loopback or
    // a remote https Space); a worker must reach the public origin its
    // Supervisor injected.
    if worker {
        normalized_worker_url(&config.space_url).context("the worker Space URL is not usable")?;
    }
    let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
    let boot_id = boot_token();
    let processes: Arc<ProcessManager> = Arc::new(ProcessManager::with_scope(format!(
        "{}-{boot_id}",
        config.computer
    )));
    let mut retry = RECONNECT_MIN;
    let mut consecutive_failures = 0_u32;
    // When this Worker last reached a Space. A Local Computer has no guard, and
    // a Worker that never answered counts its window from boot.
    let mut last_reached = worker.then(Instant::now);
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
            &isolation,
            worker,
            Arc::clone(&runtimes),
            Arc::clone(&processes),
            &acknowledged,
            channel_stop.clone(),
            machine.clone(),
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
        let failed = match served {
            Ok(()) => None,
            Err(error) => {
                // A tree that could not confirm its exit is not a lost
                // connection: reconnecting would hide a process still running.
                if error.downcast_ref::<channel::UnconfirmedTrees>().is_some() {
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
                    break Err(error);
                }
                // A Space that rejected this machine's credential will keep
                // rejecting it until the machine pairs again; retrying forever
                // would hide that from the User.
                if channel::refused_credential(&error) {
                    tracing::error!(
                        target: "neha::computer",
                        event = "computer.connect.failed",
                        space_key = %config.space_key,
                        space_url = %config.space_url,
                        computer_id = %config.computer,
                        reason = if channel::refused_by_proxy(&error) { "proxy" } else { "credential" },
                        error_kind = if channel::refused_by_proxy(&error) { "proxy" } else { "credential" },
                        "the Local Computer's pairing was refused and will not be retried"
                    );
                    break Err(error);
                }
                Some(error)
            }
        };
        if let Some(last_reached) = last_reached.as_mut() {
            // A channel that was acknowledged reached the Space until this
            // failure: only a run of attempts that never got through counts as
            // an orphan.
            if acknowledged.load(Ordering::Relaxed) {
                *last_reached = Instant::now();
            }
            let unreachable = last_reached.elapsed();
            let background_running = processes
                .background_sessions()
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
        if acknowledged.load(Ordering::Relaxed) {
            consecutive_failures = 0;
            retry = RECONNECT_MIN;
        } else {
            consecutive_failures = consecutive_failures.saturating_add(1);
        }
        let (base, next_retry) = next_reconnect_delay(worker, consecutive_failures, retry);
        if let Some(error) = failed {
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
        }
        let delay = base + Duration::from_millis(rand::rng().random_range(0..250));
        tokio::select! {
            () = stop_requested(&mut stopped) => break Ok(()),
            () = tokio::time::sleep(delay) => {}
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
    use std::time::Duration;

    use super::{
        ORPHAN_DISCONNECT, RECONNECT_MIN, boot_token, next_reconnect_delay, orphaned,
        parse_orphan_disconnect,
    };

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
            crate::local::HOSTED_BACKGROUND_MAX_TTL,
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
