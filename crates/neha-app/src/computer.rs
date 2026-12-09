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
    Config, Pairings, config_directory, denied_paths, hidden_roots, normalized_worker_url,
    refuse_older_pairing, refuse_workspaces, same_origin, usable_token,
};
pub(crate) use pairing::{
    cli_session_name, credential_path, display_pairing_code, is_loopback_space_url,
    migrate_legacy_credential, normalized_any_space_url,
};

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Returns the directories this machine's Computer credentials live in.
///
/// This is the same resolution the Computer daemon uses for its hidden roots:
/// the Computer configuration directory (`computer.json` with the channel
/// token), the standard configuration directory (the CLI's session credential
/// and Space tickets), and the directory `NEHA_CREDENTIAL` names. `neha serve`
/// adds them to the Space's private roots so a local `stdio` MCP server cannot
/// read them. Nothing is created.
pub(crate) fn credential_private_roots() -> neha_space::config::PrivateRoots {
    pairing::private_roots_without_creating()
}

use anyhow::{Context as _, Result, bail};
use neha_computer::LocalRuntime;
#[cfg(feature = "test-support")]
pub(crate) use neha_computer::resident::{RuntimeKey, folder_for};
pub(crate) use neha_computer::resident::{Runtimes, bot_runtime};
use rand::RngExt as _;

use crate::signals;
use neha_space::diagnostics::scrub_error;

/// One write the desktop shell asks the CLI to apply to the pairing table.
///
/// The shell never writes `computer.json` itself: every change re-reads the
/// table under the same file lock a concurrent `computer pair` takes.
pub struct PairingApply {
    pub operation: PairingOperation,
    pub space_key: String,
    pub space_url: Option<String>,
    pub computer: Option<String>,
    pub workspace: Option<PathBuf>,
    pub from_key: Option<String>,
}

/// The one edit a [`PairingApply`] names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PairingOperation {
    Upsert,
    Refresh,
    Migrate,
    RemoveIf,
}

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

/// Starts the daemon for the saved pairings.
///
/// With `--space`, one Space is served; without it, every paired Space is
/// served on its own channel, each with its own Workspace, runtime cache, and
/// reconnect pace. One stop signal ends them all.
pub async fn run(space: Option<String>, workspace: Option<PathBuf>) -> Result<()> {
    // An older release saved its pairing beside the user's home; it is never
    // migrated, and it must not be ignored now that one file holds every
    // Space.
    refuse_older_pairing()?;
    // A session credential left in the working directory by the old resolver
    // is a secret a Bot could read; refuse to serve when it cannot be cleaned.
    migrate_legacy_credential()?;
    let pairing_directory = config_directory()?;
    let pairings = Pairings::load()?;
    let mut configs = selected_pairings(&pairings, space.as_deref())?;
    // The desktop shell starts this daemon for the Space it shows. Its
    // environment names that origin as an assertion, not as a selector: the
    // selected pairing must be exactly that origin, and a machine paired with
    // several Spaces needs `--space`.
    if let Some(expected) = desktop_space_url()? {
        assert_desktop_origin(&configs, &pairings, &expected)?;
    }
    // The refusal below is about the saved table, not about how many Spaces
    // this run serves.
    apply_workspace(
        &mut configs,
        space.is_some(),
        pairings.spaces().len(),
        workspace,
    )?;
    let configs = configs
        .into_iter()
        .map(|config| {
            let key = config.space_key.clone();
            config.normalized().with_context(|| {
                format!("the saved pairing for {key} is not usable; run `neha computer pair` again")
            })
        })
        .collect::<Result<Vec<_>>>()?;
    // Validate the whole pairing table with the selected Spaces' current
    // roots: serving one Space must not leave its overridden Workspace
    // overlapping another pairing's.
    refuse_workspaces(
        &pairing_directory,
        &pairing_table_workspaces(&pairings, &configs),
    )?;

    for config in &configs {
        println!(
            "Computer {} is running for {}.",
            config.computer, config.space_url
        );
        println!("Workspace root: {}", config.workspace.display());
    }
    println!("Press Ctrl-C to stop.");

    // Every Space shares the one configuration root, so the hidden and denied
    // paths are the same for each channel.
    let hidden = hidden_roots()?;
    let denied = denied_paths()?;
    // A machine that cannot fence a command never serves as a Computer.
    fence(&hidden)?;
    // The machine's one physical screen has one controller, whichever Space
    // asks. All channels share this gate, and its file lock also excludes a
    // second `run --space` process; Workspaces and credentials stay separate.
    let machine_controls: screen::MachineControls = Arc::new(Mutex::new(
        screen::MachineControl::with_lock_file(machine_control_lock_path()?),
    ));
    let (stop_tx, _) = tokio::sync::watch::channel(false);
    let mut shutdown = signals::Stop::install().context("cannot listen for a stop signal")?;
    let mut tasks = tokio::task::JoinSet::new();
    for config in configs {
        let hidden = hidden.clone();
        let denied = denied.clone();
        let stopped = stop_tx.subscribe();
        let machine = machine_controls.clone();
        tasks.spawn(async move {
            serve_space(config, false, hidden, denied, stopped, Some(machine)).await
        });
    }
    supervise(tasks, stop_tx, &mut shutdown).await
}

/// Prints the Spaces this machine is paired with.
pub fn pairings() -> Result<()> {
    let Some(saved) = Pairings::load_optional()? else {
        println!("This machine is not paired with any Space; run `neha computer pair`.");
        return Ok(());
    };
    if saved.is_empty() {
        println!("This machine is not paired with any Space; run `neha computer pair`.");
        return Ok(());
    }
    for config in saved.spaces() {
        println!(
            "{}  {}  {}  {}",
            config.space_key,
            config.space_url,
            config.computer,
            config.workspace.display()
        );
    }

    Ok(())
}

/// Prints the validated pairing table as JSON for the desktop shell.
///
/// The output keeps tokens out of the pipe. Workspaces are checked against the
/// configuration directory and each other after resolving symlinks, so a table
/// a Browser might read cannot point one Space's daemon at another's files.
/// Every record is already checked by the table's one reader, so the shell
/// takes this output as it is.
pub fn pairings_json() -> Result<()> {
    let saved = Pairings::load_optional()?.unwrap_or_default();
    let config_directory = config_directory()?;
    let workspaces: Vec<PathBuf> = saved
        .spaces()
        .iter()
        .map(|config| config.workspace.clone())
        .collect();
    refuse_workspaces(&config_directory, &workspaces)?;
    let spaces: Vec<serde_json::Value> = saved
        .spaces()
        .iter()
        .map(|config| {
            serde_json::json!({
                "space_key": &config.space_key,
                "space_url": &config.space_url,
                "computer": &config.computer,
                "workspace": config.workspace.to_string_lossy(),
            })
        })
        .collect();
    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({
            "version": 2,
            "spaces": spaces,
        }))?
    );

    Ok(())
}

/// Applies one desktop pairing-table edit under the machine's pairing lock.
///
/// An upsert reads its token from stdin as `{"token":"…"}` so a secret never
/// reaches an argument list; refresh, migrate, and remove-if read nothing.
pub fn pairings_apply(apply: PairingApply) -> Result<()> {
    let PairingApply {
        operation,
        space_key,
        space_url,
        computer,
        workspace,
        from_key,
    } = apply;
    let token = match operation {
        PairingOperation::Upsert => Some(read_pairing_token()?),
        PairingOperation::Refresh | PairingOperation::Migrate | PairingOperation::RemoveIf => None,
    };
    let update = match operation {
        PairingOperation::Upsert => {
            let computer = computer.context("an upsert needs --computer")?;
            let workspace = workspace.context("an upsert needs --workspace")?;
            pairing::PairingUpdate::Upsert {
                space_key,
                space_url: space_url.context("an upsert needs --space-url")?,
                computer,
                token: token.context("an upsert needs a token on stdin")?,
                workspace,
            }
        }
        PairingOperation::Refresh => pairing::PairingUpdate::Refresh {
            space_key,
            space_url: space_url.context("a refresh needs --space-url")?,
        },
        PairingOperation::Migrate => {
            let from_key = from_key.context("a migrate needs --from-key")?;
            let workspace = workspace.context("a migrate needs --workspace")?;
            pairing::PairingUpdate::Migrate {
                space_key,
                space_url: space_url.context("a migrate needs --space-url")?,
                from_key,
                workspace,
            }
        }
        PairingOperation::RemoveIf => pairing::PairingUpdate::RemoveIf {
            space_key,
            computer,
        },
    };
    let changed = pairing::apply_pairing_update(update)?;
    println!("{}", serde_json::json!({ "changed": changed }));

    Ok(())
}

/// Reads the one token an upsert carries, without echoing it in an error.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingToken {
    token: String,
}

fn read_pairing_token() -> Result<String> {
    let input: PairingToken = serde_json::from_reader(std::io::stdin().lock())
        .context("the pairing token is not valid JSON")?;
    if !usable_token(&input.token) {
        bail!("the pairing token is empty or carries surrounding whitespace");
    }

    Ok(input.token)
}

/// Forgets one Space's pairing and keeps every other Space.
pub fn unpair(space: &str) -> Result<()> {
    // Re-read under the machine's lock: another Space may have been paired or
    // forgotten while this command was starting.
    let config = Pairings::update(|saved| {
        let config = saved
            .find(space)?
            .with_context(|| format!("no Local Computer pairing matches {space}"))?;
        saved.remove(&config.space_key);

        Ok(config)
    })?;
    println!(
        "Unpaired Computer {} from {}.",
        config.computer, config.space_url
    );

    Ok(())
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
    let serving = serve_space(config, true, Vec::new(), Vec::new(), stopped, None);
    tokio::pin!(serving);
    tokio::select! {
        result = &mut serving => result,
        reason = shutdown.wait() => {
            stop(reason);
            stop_tx.send_replace(true);
            let _ = serving.await;
            Ok(())
        }
    }
}

/// Serves one Space until the daemon stops, reconnecting after every failure.
///
/// Each Space gets its own runtime cache and backoff, so one Space going away,
/// or refusing this machine's credential, never disturbs another.
async fn serve_space(
    config: Config,
    worker: bool,
    hidden: Vec<PathBuf>,
    denied: Vec<PathBuf>,
    mut stopped: tokio::sync::watch::Receiver<bool>,
    machine: Option<screen::MachineControls>,
) -> Result<()> {
    // Refuse a saved Space URL this build cannot serve before opening
    // anything: a Local Computer keeps the origin it paired with (loopback or
    // a remote https Space); a worker must reach the public origin its
    // Supervisor injected.
    if worker {
        normalized_worker_url(&config.space_url).context("the worker Space URL is not usable")?;
    }
    let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
    let mut retry = RECONNECT_MIN;
    let mut consecutive_failures = 0_u32;
    loop {
        if *stopped.borrow_and_update() {
            return Ok(());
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
            &acknowledged,
            channel_stop.clone(),
            machine.clone(),
        ));
        let served = tokio::select! {
            () = stop_requested(&mut stopped) => {
                // The connect future may already have started DNS on Tokio's
                // blocking pool. Always join its ordinary cancellation path
                // before the runtime shuts down.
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
                        space_key = %config.space_key,
                        space_url = %config.space_url,
                        computer_id = %config.computer,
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
                        space_key = %config.space_key,
                        space_url = %config.space_url,
                        computer_id = %config.computer,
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
                space_key = %config.space_key,
                space_url = %config.space_url,
                computer_id = %config.computer,
                error_message = scrub_error(&format!("{error:#}")).as_str(),
                retry_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX),
                "the Local Computer lost its channel and will reconnect"
            );
        }
        let delay = base + Duration::from_millis(rand::rng().random_range(0..250));
        tokio::select! {
            () = stop_requested(&mut stopped) => return Ok(()),
            () = tokio::time::sleep(delay) => {}
        }
        retry = next_retry;
    }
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

/// Returns the Space the desktop shell expects this daemon to serve.
fn desktop_space_url() -> Result<Option<String>> {
    let Some(value) = std::env::var_os("NEHA_DESKTOP_SPACE_URL") else {
        return Ok(None);
    };
    let value = value
        .to_str()
        .context("NEHA_DESKTOP_SPACE_URL is not valid UTF-8")?;

    Ok(Some(normalized_any_space_url(value).context(
        "NEHA_DESKTOP_SPACE_URL is not a usable Space URL",
    )?))
}

/// Returns the pairings one `computer run` invocation serves.
fn selected_pairings(pairings: &Pairings, requested: Option<&str>) -> Result<Vec<Config>> {
    let selected = match requested {
        Some(space) => vec![pairings.find(space)?.with_context(|| {
            format!("no Local Computer pairing matches {space}; run `neha computer pair --space {space}`")
        })?],
        None => pairings.spaces().to_vec(),
    };
    if selected.is_empty() {
        bail!("not paired: this machine has no saved Local Computer; run `neha computer pair`");
    }

    Ok(selected)
}

/// Asserts that the desktop shell's origin names the one pairing this run
/// serves.
///
/// `NEHA_DESKTOP_SPACE_URL` is not a selector: it says which origin the shell
/// is showing so a daemon started by hand or for another Space cannot report
/// online under the wrong window. A changed origin, a missing pairing, or
/// several saved Spaces without `--space` is refused.
fn assert_desktop_origin(selected: &[Config], pairings: &Pairings, expected: &str) -> Result<()> {
    let matches =
        selected.len() == 1 && same_origin(&selected[0].space_url, expected).unwrap_or(false);
    if !matches {
        let paired = match pairings.spaces().len() {
            1 => "1 Space".to_owned(),
            count => format!("{count} Spaces"),
        };
        bail!(
            "the Local Computer pairing belongs to another Space; this machine is paired with \
             {paired}; pass --space <space_key>, or let the desktop pass --space"
        );
    }

    Ok(())
}

/// Applies one `--workspace` override to the selected Space.
fn apply_workspace(
    configs: &mut [Config],
    explicit_space: bool,
    paired: usize,
    workspace: Option<PathBuf>,
) -> Result<()> {
    let Some(workspace) = workspace else {
        return Ok(());
    };
    // One directory cannot be the Workspace of several Spaces: each Bot folder
    // would be visible to every Space.
    if !explicit_space && paired > 1 {
        bail!(
            "this machine is paired with {} Spaces; pass --space with --workspace to choose the \
             Space that gets {}",
            paired,
            workspace.display()
        );
    }
    std::fs::create_dir_all(&workspace)
        .with_context(|| format!("cannot create {}", workspace.display()))?;
    let workspace = std::fs::canonicalize(&workspace)
        .with_context(|| format!("cannot resolve {}", workspace.display()))?;
    if let Some(config) = configs.first_mut() {
        config.workspace = workspace;
    }

    Ok(())
}

/// Returns every saved Workspace with the selected Spaces' roots substituted.
///
/// The final overlap check covers the whole table, so a `--workspace` override
/// for one Space cannot leave another pairing's root nested in it.
fn pairing_table_workspaces(pairings: &Pairings, selected: &[Config]) -> Vec<PathBuf> {
    let mut table: Vec<PathBuf> = pairings
        .spaces()
        .iter()
        .map(|saved| saved.workspace.clone())
        .collect();
    for config in selected {
        match pairings
            .spaces()
            .iter()
            .position(|saved| saved.space_key == config.space_key)
        {
            Some(index) => table[index] = config.workspace.clone(),
            None => table.push(config.workspace.clone()),
        }
    }

    table
}

/// Returns the machine-wide lock file for physical screen control.
///
/// The path is deliberately independent of `NEHA_COMPUTER_HOME` and the
/// pairing table: the desktop app keeps its Computer pairing under its own
/// Electron directory while the CLI keeps another, and both run on one
/// machine with one physical screen. Every daemon of this OS user/session
/// must contend for this one file. An explicit override of the configuration
/// directory still shares the machine.
///
/// Unix uses the user's home cache, never an optional `XDG_RUNTIME_DIR`: two
/// daemons of the same user must resolve one inode even when one process did
/// not inherit that variable. A missing home is an error, not a fallback.
fn machine_control_lock_path() -> Result<PathBuf> {
    #[cfg(windows)]
    let path = machine_control_lock_path_from(std::env::var_os("LOCALAPPDATA").map(PathBuf::from));
    #[cfg(not(windows))]
    let path = machine_control_lock_path_from(std::env::var_os("HOME").map(PathBuf::from));

    path
}

/// Returns the machine lock under the user's home, for tests.
#[cfg(not(windows))]
pub(super) fn machine_control_lock_path_from(user_home: Option<PathBuf>) -> Result<PathBuf> {
    let user_home =
        user_home.context("HOME is not set; cannot find the machine's physical-screen lock")?;

    #[cfg(target_os = "macos")]
    let path = user_home
        .join("Library")
        .join("Application Support")
        .join("Neha")
        .join("machine-control.lock");
    #[cfg(all(unix, not(target_os = "macos")))]
    let path = user_home
        .join(".cache")
        .join("neha")
        .join("machine-control.lock");

    Ok(path)
}

/// Returns the machine lock from known environment values, for tests.
#[cfg(windows)]
pub(super) fn machine_control_lock_path_from(local_app_data: Option<PathBuf>) -> Result<PathBuf> {
    let base = local_app_data
        .context("LOCALAPPDATA is not set; cannot find the machine's physical-screen lock")?;

    Ok(base.join("Neha").join("machine-control.lock"))
}

/// Models the two environment cases a Unix daemon may see, for the regression
/// test that an `XDG_RUNTIME_DIR` value cannot split the lock.
#[cfg(all(test, unix, not(target_os = "macos")))]
fn machine_control_lock_path_with_runtime(
    user_home: Option<PathBuf>,
    _runtime_directory: Option<PathBuf>,
) -> Result<PathBuf> {
    machine_control_lock_path_from(user_home)
}

/// Watches stdin for the desktop shell closing its private pipe.
fn stdin_eof() -> Option<tokio::sync::oneshot::Receiver<()>> {
    if std::env::var_os("NEHA_DESKTOP_STOP_ON_EOF").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return None;
    }
    // A dedicated blocking read can outlive an OS signal. Keeping it off
    // Tokio's blocking pool lets the process exit even if stdin stays open.
    let (closed, owner) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        let _ = closed.send(());
    });

    Some(owner)
}

/// Serves every selected Space until the User stops the daemon or every Space
/// has stopped serving this machine.
async fn supervise(
    mut tasks: tokio::task::JoinSet<Result<()>>,
    stop_tx: tokio::sync::watch::Sender<bool>,
    shutdown: &mut signals::Stop,
) -> Result<()> {
    let total = tasks.len();
    let mut supervisor = Supervisor::new(total);
    let mut first_error: Option<anyhow::Error> = None;
    let eof = stdin_eof();
    let eof = async move {
        match eof {
            Some(closed) => {
                let _ = closed.await;
            }
            None => std::future::pending().await,
        }
    };
    tokio::pin!(eof);
    loop {
        tokio::select! {
            reason = shutdown.wait() => {
                stop(reason);
                stop_tx.send_replace(true);
                while tasks.join_next().await.is_some() {}
                return Ok(());
            }
            () = &mut eof => {
                tracing::info!(
                    target: "neha::computer",
                    event = "computer.stop",
                    reason = %signals::StopReason::Desktop,
                    "the Local Computer is stopping"
                );
                stop_tx.send_replace(true);
                while tasks.join_next().await.is_some() {}
                return Ok(());
            }
            Some(joined) = tasks.join_next() => {
                let outcome = space_outcome(joined, &mut first_error);
                if supervisor.finished(outcome) == Decision::Exit {
                    return exit_result(&supervisor, first_error, total);
                }
            }
        }
    }
}

/// What one Space's channel task did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SpaceOutcome {
    /// It stopped because the daemon is stopping.
    Stopped,
    /// The Space refused this machine's credential; the pairing is dead.
    Revoked,
    /// It ended with an error the daemon does not retry.
    Failed,
}

/// How many Spaces the daemon still serves and how the finished ones ended.
#[derive(Debug, Eq, PartialEq)]
struct Supervisor {
    active: usize,
    revoked: usize,
    failed: usize,
}

/// What the daemon does after one Space's channel ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Decision {
    /// Other Spaces are still serving.
    KeepServing,
    /// No Space remains; the daemon exits.
    Exit,
}

impl Supervisor {
    fn new(active: usize) -> Self {
        Self {
            active,
            revoked: 0,
            failed: 0,
        }
    }

    /// Records one finished Space and says whether any Space remains.
    fn finished(&mut self, outcome: SpaceOutcome) -> Decision {
        self.active = self.active.saturating_sub(1);
        match outcome {
            SpaceOutcome::Stopped => {}
            SpaceOutcome::Revoked => self.revoked += 1,
            SpaceOutcome::Failed => self.failed += 1,
        }
        if self.active == 0 {
            Decision::Exit
        } else {
            Decision::KeepServing
        }
    }
}

/// Classifies one finished Space task.
fn space_outcome(
    joined: std::result::Result<Result<()>, tokio::task::JoinError>,
    first_error: &mut Option<anyhow::Error>,
) -> SpaceOutcome {
    match joined {
        Ok(Ok(())) => SpaceOutcome::Stopped,
        Ok(Err(error)) => {
            let outcome = if refused_credential(&error) {
                SpaceOutcome::Revoked
            } else {
                SpaceOutcome::Failed
            };
            if first_error.is_none() {
                *first_error = Some(error);
            }
            outcome
        }
        Err(error) => {
            // The payload may carry private data; the diagnostics name only
            // the failure.
            let error = if error.is_panic() {
                anyhow::anyhow!("the Local Computer channel task panicked")
            } else {
                anyhow::anyhow!("the Local Computer channel task ended: {error}")
            };
            tracing::error!(
                target: "neha::computer",
                event = "computer.channel.failed",
                error_message = scrub_error(&error.to_string()).as_str(),
                "a Computer channel ended"
            );
            if first_error.is_none() {
                *first_error = Some(error);
            }
            SpaceOutcome::Failed
        }
    }
}

/// Builds the error the daemon exits with when its Spaces stopped serving it.
fn exit_result(
    supervisor: &Supervisor,
    first_error: Option<anyhow::Error>,
    total: usize,
) -> Result<()> {
    match first_error {
        Some(error) if total > 1 => Err(error.context(format!(
            "every one of the {total} paired Spaces stopped serving this machine \
             ({} revoked, {} failed)",
            supervisor.revoked, supervisor.failed
        ))),
        Some(error) => Err(error),
        None => Ok(()),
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
        /// The stable identity of this Space in the pairing table.
        pub fn space_key(&self) -> &str {
            &self.0.space_key
        }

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
            space_key: "http://127.0.0.1:7337".to_owned(),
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
        let desktop_starts = Arc::new(tokio::sync::Mutex::new(()));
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
            desktop_starts: &desktop_starts,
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
            None,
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

    /// Returns the Workspace root a newly paired Space gets.
    pub fn space_workspace_from(
        user_home: Option<PathBuf>,
        space_key: &str,
    ) -> anyhow::Result<PathBuf> {
        super::pairing::space_workspace_from(user_home, space_key)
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

    #[test]
    fn one_revoked_space_leaves_the_others_serving() {
        let mut supervisor = Supervisor::new(2);

        assert_eq!(
            supervisor.finished(SpaceOutcome::Revoked),
            Decision::KeepServing
        );
        assert_eq!(supervisor.revoked, 1);
        assert_eq!(supervisor.active, 1);

        // Only the last Space ending stops the daemon.
        assert_eq!(supervisor.finished(SpaceOutcome::Revoked), Decision::Exit);
        assert_eq!(supervisor.revoked, 2);
    }

    #[test]
    fn the_last_space_to_stop_ends_the_daemon() {
        let mut supervisor = Supervisor::new(1);

        assert_eq!(supervisor.finished(SpaceOutcome::Stopped), Decision::Exit);
        assert_eq!(supervisor.failed, 0);
    }

    #[test]
    fn the_machine_control_lock_does_not_depend_on_the_pairing_directory() {
        let home = PathBuf::from("/home/ada");

        #[cfg(not(windows))]
        {
            let first = machine_control_lock_path_from(Some(home.clone())).unwrap();
            let second = machine_control_lock_path_from(Some(home.clone())).unwrap();
            assert_eq!(first, second);
            assert!(first.ends_with("machine-control.lock"));
            #[cfg(target_os = "macos")]
            assert_eq!(
                first,
                home.join("Library")
                    .join("Application Support")
                    .join("Neha")
                    .join("machine-control.lock")
            );
            #[cfg(all(unix, not(target_os = "macos")))]
            assert_eq!(first, home.join(".cache/neha/machine-control.lock"));
            let error = machine_control_lock_path_from(None)
                .unwrap_err()
                .to_string();
            assert!(error.contains("HOME"), "{error}");
        }

        #[cfg(windows)]
        {
            let local = PathBuf::from("C:\\Users\\ada\\AppData\\Local");
            let first = machine_control_lock_path_from(Some(local.clone())).unwrap();
            let second = machine_control_lock_path_from(Some(local)).unwrap();
            assert_eq!(first, second);
            assert_eq!(
                first,
                PathBuf::from("C:\\Users\\ada\\AppData\\Local")
                    .join("Neha")
                    .join("machine-control.lock")
            );
            let error = machine_control_lock_path_from(None)
                .unwrap_err()
                .to_string();
            assert!(error.contains("LOCALAPPDATA"), "{error}");
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_runtime_directory_does_not_split_the_unix_machine_lock() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().to_path_buf();

        // One process inherited an absolute XDG_RUNTIME_DIR, another did not.
        // Both must resolve the same lock inode under the user's home cache.
        let with_runtime = machine_control_lock_path_with_runtime(
            Some(home.clone()),
            Some(PathBuf::from("/run/user/1000")),
        )
        .unwrap();
        let without_runtime = machine_control_lock_path_from(Some(home.clone())).unwrap();
        assert_eq!(with_runtime, without_runtime);
        assert_eq!(with_runtime, home.join(".cache/neha/machine-control.lock"));

        // Same path means one lock domain: the second claim is refused while
        // the first owns the file.
        let mut first = super::screen::MachineControl::with_lock_file(with_runtime);
        let mut second = super::screen::MachineControl::with_lock_file(without_runtime);
        assert!(first.claim("https://a.example.com"));
        assert!(!second.claim("https://b.example.com"));
        first.release("https://a.example.com");
        assert!(second.claim("https://b.example.com"));
    }
}
