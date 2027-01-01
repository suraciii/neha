//! The machine side of a Local Computer: pairing and the channel daemon.
//!
//! `neha computer pair` exchanges the one-use ticket `neha serve` wrote for a
//! credential, and saves it in the configuration directory. `neha computer run`
//! then serves the Space over one outgoing WebSocket; the Space never connects
//! to this machine.
//!
//! The daemon listens on no port and runs each action natively with the machine
//! user's rights: a Bot reaches what that user reaches, while the file tools
//! keep the Computer's own configuration out of reach and every process tree is
//! reaped on timeout, cancel, or disconnect. Reading and running are separate
//! tasks, so a Space that goes away is noticed at once and the shell it asked
//! for is killed instead of running on unattended.

mod pairing;

#[cfg(all(test, feature = "test-support"))]
mod local_computer_tests;

pub use pairing::pair;
use pairing::{
    Pairings, denied_paths, hidden_roots, refuse_older_pairing, refuse_workspaces, same_origin,
    usable_token,
};
pub(crate) use pairing::{
    cli_session_name, credential_path, detected_machine_name, display_pairing_code,
};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use neha_computer_daemon::daemon::{
    self, Config, MachineControls, config_directory, refused_credential,
};
pub(crate) use neha_computer_daemon::daemon::{is_loopback_space_url, normalized_any_space_url};

use anyhow::{Context as _, Result, bail};
use neha::diagnostics::scrub_error;

use crate::direct::DirectTargetExt as _;
use neha_computer_daemon::signals;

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

/// Starts the daemon for the saved pairings.
///
/// With `--space`, one Space is served; without it, every paired Space is
/// served on its own channel, each with its own Workspace, runtime cache, and
/// reconnect pace. One stop signal ends them all.
pub async fn run(
    space: Option<String>,
    workspace: Option<PathBuf>,
    max_background_processes: Option<usize>,
) -> Result<()> {
    // An older release saved its pairing beside the user's home; it is never
    // migrated, and it must not be ignored now that one file holds every
    // Space.
    refuse_older_pairing()?;
    let pairing_directory = config_directory()?;
    let pairings = Pairings::load()?;
    let mut configs = selected_pairings(&pairings, space.as_deref())?;
    if let Some(limit) = max_background_processes {
        for config in &mut configs {
            config.max_background_processes = limit;
            config.max_background_processes_pinned = true;
        }
    }
    // The desktop shell starts this daemon for the Space it shows. Its
    // environment names that origin as an assertion, not as a selector: the
    // selected pairing must be exactly that origin, and a machine paired with
    // several Spaces needs `--space`.
    if let Some(expected) = desktop_space_url()? {
        assert_desktop_origin(&configs, &pairings, &expected)?;
    }
    // The directories every channel hides and denies are resolved once before
    // any Workspace is accepted: the same set guards the working directories
    // this daemon serves.
    let hidden = hidden_roots()?;
    let denied = denied_paths()?;
    // The refusal below is about the saved table, not about how many Spaces
    // this run serves.
    let explicit_workspace = workspace.is_some();
    apply_workspace(
        &mut configs,
        &pairings,
        space.is_some(),
        pairings.spaces().len(),
        workspace,
    )?;
    let mut configs = configs
        .into_iter()
        .map(|config| {
            let key = config.space_key.clone();
            pairing::normalized(config).with_context(|| {
                format!("the saved pairing for {key} is not usable; run `neha computer pair` again")
            })
        })
        .collect::<Result<Vec<_>>>()?;
    // Every selected Workspace, including one read from a hand-edited
    // computer.json, must be a usable spelling before it is guarded or served.
    // A recorded spelling is validated without trimming or rewriting it.
    for config in &configs {
        pairing::recorded_workspace_path(&config.workspace)?;
    }
    // Validate the whole pairing table with the selected Spaces' current
    // roots: serving one Space must not leave its overridden Workspace
    // overlapping another pairing's or a directory Neha protects.
    pairing::refuse_protected_workspaces(
        &pairing_directory,
        &hidden,
        &denied,
        &pairing_table_workspaces(&pairings, &configs),
    )?;
    // A direct pair reaches its Space through a loopback bridge that this
    // process starts and stops. The saved table keeps the canonical peer
    // origin; the daemon's runtime Config points at the bridge and carries
    // the gate capability for that exact origin.
    let bridges = start_direct_bridges(&mut configs).await?;

    // Every daemon holds one lock per Space for as long as it serves it, so
    // `neha update` can tell whether replacing the executable is safe. A lock
    // another daemon already holds is reported, not refused: the lock informs
    // the update command, it does not arbitrate between daemons.
    let _daemon_locks: Vec<daemon::DaemonLock> = configs
        .iter()
        .filter_map(|config| {
            daemon::DaemonLock::acquire(&pairing_directory, &config.space_key).or_else(|| {
                println!(
                    "Another daemon already serves {}; both keep running.",
                    config.display_space_url()
                );
                None
            })
        })
        .collect();

    for config in &configs {
        println!(
            "Computer {} is running for {}.",
            config.computer,
            config.display_space_url()
        );
        println!("Working directory: {}", config.workspace.display());
    }
    println!("Press Ctrl-C to stop.");

    // The machine's one physical screen has one controller, whichever Space
    // asks. All channels share this gate, and its file lock also excludes a
    // second `run --space` process; Workspaces and credentials stay separate.
    let machine_controls: MachineControls = daemon::machine_controls(machine_control_lock_path()?);
    let (stop_tx, _) = tokio::sync::watch::channel(false);
    let mut shutdown = signals::Stop::install().context("cannot listen for a stop signal")?;
    let mut tasks = tokio::task::JoinSet::new();
    let total = configs.len();
    let work = Arc::new(daemon::WorkTracker::default());
    let stdin_control = stdin_control_loop();
    let desktop_inbound = stdin_control.inbound.clone();
    let desktop_power = stdin_control.power.clone();
    for config in configs {
        let work = Arc::clone(&work);
        let hidden = hidden.clone();
        let denied = denied.clone();
        let stopped = stop_tx.subscribe();
        let machine = machine_controls.clone();
        let store = workspace_store(&pairing_directory, &config.space_key);
        let desktop_inbound = desktop_inbound.clone();
        let desktop_power = desktop_power.clone();
        // A multi-Space daemon restarts one Space in place; reload a changed
        // working directory before each attempt unless --working-dir overrides it.
        let refresh = (!explicit_workspace).then(|| pairing_directory.clone());
        if total == 1 {
            tasks.spawn(async move {
                daemon::serve_space_with_work(
                    config,
                    false,
                    hidden,
                    denied,
                    stopped,
                    Some(machine),
                    Some(store),
                    work,
                    desktop_inbound,
                    Some(desktop_power),
                )
                .await
            });
        } else {
            tasks.spawn(serve_space_with_restarts(
                config,
                hidden,
                denied,
                stopped,
                machine,
                store,
                refresh,
                work,
                desktop_inbound,
                desktop_power,
            ));
        }
    }
    let result = supervise(tasks, stop_tx, &mut shutdown, stdin_control.closed).await;
    shutdown_bridges(bridges).await;
    result
}

/// Starts one local bridge for every direct Config and points its runtime URL
/// at the bridge.
///
/// Non-direct Configs are left untouched. A failure shuts down every bridge
/// already started before returning, so no bridge outlives a failed start.
pub(crate) async fn start_direct_bridges(
    configs: &mut [Config],
) -> Result<Vec<crate::direct::DirectBridgeHandle>> {
    let mut bridges = Vec::new();
    for config in configs {
        let Some(saved) = config.direct.as_ref() else {
            continue;
        };
        let target = pairing::direct_target_from_saved(saved);
        let canonical = config.space_url.clone();
        if !target.is_usable() {
            shutdown_bridges(bridges).await;
            bail!(
                "the saved direct pairing for {canonical} is not usable; pair this machine \
                 again with `neha computer pair --connect`"
            );
        }
        let handle = match crate::direct::start_computer_bridge(&target).await {
            Ok(handle) => handle,
            Err(error) => {
                shutdown_bridges(bridges).await;
                return Err(error)
                    .with_context(|| format!("cannot start the local bridge for {canonical}"));
            }
        };
        // A relay grant close to expiry is renewed through the bridge this
        // machine just opened, with the credential the Space admits it by.
        let computer_token = config.token.clone();
        crate::direct::renew_relay_grant(&handle, &target, &computer_token, |relay_token| {
            if let Some(saved) = config.direct.as_mut() {
                saved.relay_token = Some(relay_token.to_owned());
            }
            pairing::Pairings::save_direct_relay_token(&config.space_key, relay_token)
        })
        .await;
        // A Local Computer daemon keeps its bridges for the whole process:
        // schedule the renewal at the 10-day threshold too, not only at start.
        let mut task_target = target.clone();
        task_target.relay_token = config
            .direct
            .as_ref()
            .and_then(|saved| saved.relay_token.clone());
        let space_key = config.space_key.clone();
        // Detached by design: the weak client ends this task when the bridge does.
        let _renewal = crate::direct::spawn_relay_grant_renewal(
            std::sync::Arc::downgrade(&handle.client),
            handle.url.clone(),
            handle.gate_cookie.clone(),
            task_target,
            computer_token,
            move |updated| {
                let token = updated
                    .relay_token
                    .as_deref()
                    .context("the renewed relay grant is missing")?;
                pairing::Pairings::save_direct_relay_token(&space_key, token)
            },
        );
        config.space_url = handle.url.clone();
        config.bridge = Some(daemon::BridgeAccess {
            origin: handle.url.clone(),
            gate_cookie: handle.gate_cookie.clone(),
            peer_origin: handle.peer_origin.clone(),
        });
        bridges.push(handle);
    }
    Ok(bridges)
}

/// Stops every bridge a failed start already opened.
pub(crate) async fn shutdown_bridges(bridges: Vec<crate::direct::DirectBridgeHandle>) {
    for bridge in bridges {
        bridge.bridge.shutdown().await;
    }
}

/// How long a multi-Space daemon waits before starting a Space again after a
/// recoverable exit or panic.
const RESTART_MIN: Duration = Duration::from_secs(1);

/// The longest wait before restarting one Space in a multi-Space daemon.
const RESTART_MAX: Duration = Duration::from_secs(60);

/// Waits until the shared stop channel asks this Space's daemon to end.
async fn wait_for_stop(stopped: &mut tokio::sync::watch::Receiver<bool>) {
    if *stopped.borrow_and_update() {
        return;
    }
    let _ = stopped.changed().await;
}

/// Whether one Space's failure ends that Space for good.
///
/// Only a stop request, a dead credential (401), and managed trees whose exit
/// the daemon could not confirm are permanent. A proxy refusal (403) after its
/// retry window and a panicked channel are recoverable in a multi-Space
/// daemon: that Space is started again while every other Space keeps serving.
fn permanent_space_failure(error: &anyhow::Error) -> bool {
    daemon::unconfirmed_trees(error)
        || daemon::stopped_by_request(error)
        || refused_credential(error)
}

/// Serves one Space in a multi-Space daemon, restarting it after a recoverable
/// exit or panic.
#[allow(clippy::too_many_arguments)]
async fn serve_space_with_restarts(
    config: Config,
    hidden: Vec<PathBuf>,
    denied: Vec<PathBuf>,
    stopped: tokio::sync::watch::Receiver<bool>,
    machine: MachineControls,
    store: daemon::WorkspaceStore,
    pairing_directory: Option<PathBuf>,
    work: Arc<daemon::WorkTracker>,
    desktop_inbound: Option<tokio::sync::broadcast::Sender<daemon::DesktopInboundEvent>>,
    desktop_power: daemon::DesktopPowerCell,
) -> Result<()> {
    let attempt_stopped = stopped.clone();
    serve_with_restarts(stopped, Arc::new(neha_net::clock::SystemClock), move || {
        let mut config = config.clone();
        if let Some(directory) = &pairing_directory
            && let Ok(pairings) = Pairings::load_from(&pairing::config_path_in(directory))
            && let Some(saved) = pairings
                .spaces()
                .iter()
                .find(|saved| saved.space_key == config.space_key)
        {
            let others: Vec<PathBuf> = pairings
                .spaces()
                .iter()
                .filter(|other| other.space_key != config.space_key)
                .map(|other| other.workspace.clone())
                .collect();
            // A table edited while the daemon runs cannot move a served Space
            // into a protected directory; the validated root stays in use until
            // the next start refuses the table.
            if pairing::refuse_protected_workspace_in(directory, &saved.workspace, &others).is_ok()
            {
                config.workspace = saved.workspace.clone();
            }
            if !config.max_background_processes_pinned {
                config.max_background_processes = saved.max_background_processes;
            }
        }
        let hidden = hidden.clone();
        let denied = denied.clone();
        let stopped = attempt_stopped.clone();
        let machine = machine.clone();
        let store = Arc::clone(&store);
        let work = Arc::clone(&work);
        let desktop_inbound = desktop_inbound.clone();
        let desktop_power = desktop_power.clone();
        async move {
            daemon::serve_space_with_work(
                config,
                false,
                hidden,
                denied,
                stopped,
                Some(machine),
                Some(store),
                work,
                desktop_inbound,
                Some(desktop_power),
            )
            .await
        }
    })
    .await
}

/// Returns the daemon hook that persists one Space's new working directory.
///
/// The hook captures the pairing directory this daemon read at startup and the
/// Space it serves, so a change writes the same table the daemon was launched
/// from and cannot touch another Space's record. Its check runs before the
/// daemon creates anything, so a candidate overlapping another Space's
/// Workspace or a protected directory is refused without an empty directory
/// left behind.
fn workspace_store(pairing_directory: &Path, space_key: &str) -> daemon::WorkspaceStore {
    workspace_store_for(pairing_directory, space_key, config_directory)
}

/// Builds the daemon hooks with a known configuration-directory resolver.
fn workspace_store_for<F>(
    pairing_directory: &Path,
    space_key: &str,
    current_configuration_directory: F,
) -> daemon::WorkspaceStore
where
    F: Fn() -> Result<PathBuf> + Send + Sync + 'static,
{
    let current: Arc<dyn Fn() -> Result<PathBuf> + Send + Sync> =
        Arc::new(current_configuration_directory);
    let directory = pairing_directory.to_path_buf();
    let space_key = space_key.to_owned();
    let check_directory = directory.clone();
    let check_key = space_key.clone();
    let check_current = Arc::clone(&current);
    let limit_directory = directory.clone();
    let limit_key = space_key.clone();
    let limit_current = Arc::clone(&current);
    daemon::workspace_store_with_check(
        move |candidate: &Path| {
            ensure_configuration_directory(&check_directory, check_current.as_ref())?;
            check_workspace_candidate(&check_directory, &check_key, candidate)
        },
        move |candidate: &Path| {
            ensure_configuration_directory(&directory, current.as_ref())?;
            pairing::persist_workspace(&space_key, candidate).map_err(|error| format!("{error:#}"))
        },
        move |limit: usize| {
            ensure_configuration_directory(&limit_directory, limit_current.as_ref())?;
            pairing::persist_max_background_processes_at(
                &pairing::config_path_in(&limit_directory),
                &limit_key,
                limit,
            )
            .map_err(|error| format!("{error:#}"))
        },
    )
}

/// Refuses a change once this process no longer resolves the pairing
/// directory the daemon read at startup.
fn ensure_configuration_directory(
    pairing_directory: &Path,
    current_configuration_directory: &dyn Fn() -> Result<PathBuf>,
) -> Result<(), String> {
    match current_configuration_directory() {
        Ok(current) if current == pairing_directory => Ok(()),
        _ => Err(
            "the Computer's configuration directory changed; restart `neha computer run`"
                .to_owned(),
        ),
    }
}

/// Refuses a candidate working directory before the daemon creates it.
///
/// The candidate may not exist yet. It must stay clear of every other Space's
/// Workspace on this machine and of every protected directory.
fn check_workspace_candidate(
    pairing_directory: &Path,
    space_key: &str,
    candidate: &Path,
) -> Result<(), String> {
    let pairings = Pairings::load_from(&pairing::config_path_in(pairing_directory))
        .map_err(|error| format!("{error:#}"))?;
    let others: Vec<PathBuf> = pairings
        .spaces()
        .iter()
        .filter(|saved| saved.space_key != space_key)
        .map(|saved| saved.workspace.clone())
        .collect();
    pairing::refuse_workspace_among(pairing_directory, &others, candidate)
        .map_err(|error| format!("{error:#}"))
}

/// Runs one Space's daemon, starting it again with exponential backoff after a
/// recoverable failure or panic.
async fn serve_with_restarts<F, Fut>(
    mut stopped: tokio::sync::watch::Receiver<bool>,
    clock: Arc<dyn neha::clock::Clock>,
    mut serve: F,
) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    let mut retry = RESTART_MIN;
    loop {
        if *stopped.borrow_and_update() {
            return Ok(());
        }
        // One attempt runs in its own task so a panic in this Space's channel
        // is caught here rather than ending the daemon for every Space.
        let error = match tokio::spawn(serve()).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => error,
            Err(join) => {
                let error = if join.is_panic() {
                    anyhow::anyhow!("the Local Computer channel task panicked")
                } else {
                    anyhow::anyhow!("the Local Computer channel task ended: {join}")
                };
                tracing::error!(
                    target: "neha::computer",
                    event = "computer.channel.failed",
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "a Computer channel ended; its Space will be restarted"
                );
                error
            }
        };
        if *stopped.borrow() {
            return Err(error);
        }
        if permanent_space_failure(&error) {
            return Err(error);
        }
        tracing::warn!(
            target: "neha::computer",
            event = "computer.channel.restart",
            error_message = scrub_error(&error.to_string()).as_str(),
            retry_ms = u64::try_from(retry.as_millis()).unwrap_or(u64::MAX),
            "a Computer channel stopped; restarting its Space after a backoff"
        );
        let mut stop = stopped.clone();
        tokio::select! {
            () = wait_for_stop(&mut stop) => return Ok(()),
            () = clock.sleep(retry) => {}
        }
        retry = (retry * 2).min(RESTART_MAX);
    }
}

/// Prints the Spaces this machine is paired with.
pub fn pairings() -> Result<()> {
    let saved = Pairings::load_optional()?;
    print!("{}", format_pairings(saved.as_ref()));

    Ok(())
}

/// Renders the human-readable `computer pairings` output.
fn format_pairings(saved: Option<&Pairings>) -> String {
    let Some(saved) = saved.filter(|saved| !saved.is_empty()) else {
        return "This machine is not paired with any Space; run `neha computer pair`.\n".to_owned();
    };
    let mut out = String::new();
    for config in saved.spaces() {
        out.push_str(&format!(
            "{}  {}  {}  {}\n",
            config.space_key,
            config.space_url,
            config.computer,
            config.workspace.display()
        ));
    }
    out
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
            let workspace = workspace.context("an upsert needs --working-dir")?;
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
            let workspace = workspace.context("a migrate needs --working-dir")?;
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
    let config = unpair_at(&pairing::config_path()?, space)?;
    println!(
        "Unpaired Computer {} from {}.",
        config.computer, config.space_url
    );

    Ok(())
}

/// Forgets one Space's pairing in the table at `path` under its lock, and
/// removes any pending self-update record that belongs to that Space.
fn unpair_at(path: &Path, space: &str) -> Result<Config> {
    // Re-read under the machine's lock: another Space may have been paired or
    // forgotten while this command was starting.
    let config = Pairings::update_at(path, |saved| {
        let config = saved
            .find(space)?
            .with_context(|| format!("no Local Computer pairing matches {space}"))?;
        saved.remove(&config.space_key);

        Ok(config)
    })?;
    if let Some(computer_home) = path.parent() {
        daemon::clear_pending_update_for_space(computer_home, &config.space_key);
    }
    Ok(config)
}

/// Returns the Space the desktop shell expects this daemon to serve.
fn desktop_space_url() -> Result<Option<String>> {
    desktop_space_url_from(std::env::var_os("NEHA_DESKTOP_SPACE_URL").as_deref())
}

/// Parses one `NEHA_DESKTOP_SPACE_URL` value, when present.
fn desktop_space_url_from(value: Option<&std::ffi::OsStr>) -> Result<Option<String>> {
    let Some(value) = value else {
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

/// Returns the pairings `neha update` authenticates with: the one `space`
/// names, or every pairing, each checked by the table's one reader.
pub(crate) fn update_pairings(space: Option<&str>) -> Result<Vec<Config>> {
    let saved = Pairings::load_optional()?.unwrap_or_default();
    selected_pairings(&saved, space)
}

/// Validates the saved pairing and Workspace a Linux service install will use.
///
/// The service manager may run with a different environment from this shell,
/// so the caller resolves the configuration directory and user home first and
/// pins the former in the unit. This performs the same local selection and
/// workspace checks as `computer run`; it reads no credential beyond the
/// pairing table and returns only the canonical Workspace override, never a
/// token.
#[cfg(target_os = "linux")]
pub(crate) fn validate_service_pairing(
    config_directory: &std::path::Path,
    user_home: Option<&std::path::Path>,
    space: Option<&str>,
    workspace: Option<&std::path::Path>,
) -> Result<Option<PathBuf>> {
    if let Some(home) = user_home {
        pairing::refuse_older_pairing_from(Some(home))?;
    }
    let pairings = Pairings::load_from(&pairing::config_path_in(config_directory))?;
    let mut configs = selected_pairings(&pairings, space)?;
    let workspace = resolve_workspace_override(
        config_directory,
        user_home,
        &mut configs,
        space.is_some(),
        pairings.spaces().len(),
        workspace,
    )?;
    for config in &configs {
        pairing::recorded_workspace_path(&config.workspace)?;
    }
    pairing::refuse_service_workspaces(
        config_directory,
        user_home,
        &pairing_table_workspaces(&pairings, &configs),
    )?;
    Ok(workspace)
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

/// Applies one `--working-dir` override to the selected Space.
fn apply_workspace(
    configs: &mut [Config],
    pairings: &Pairings,
    explicit_space: bool,
    paired: usize,
    workspace: Option<PathBuf>,
) -> Result<()> {
    apply_workspace_with(
        configs,
        pairings,
        explicit_space,
        paired,
        workspace,
        pairing::refuse_protected_workspace,
    )
}

/// Applies one `--working-dir` override using `check_protected` before creating
/// the directory and again after canonicalizing it.
fn apply_workspace_with(
    configs: &mut [Config],
    pairings: &Pairings,
    explicit_space: bool,
    paired: usize,
    workspace: Option<PathBuf>,
    check_protected: impl Fn(&Path, &[PathBuf]) -> Result<()>,
) -> Result<()> {
    let Some(workspace) = workspace else {
        return Ok(());
    };
    refuse_workspace_override(explicit_space, paired, &workspace)?;
    let workspace = pairing::normalized_workspace_path(&workspace)?;
    let target = configs.first().map(|config| config.space_key.as_str());
    let others: Vec<PathBuf> = pairings
        .spaces()
        .iter()
        .filter(|saved| Some(saved.space_key.as_str()) != target)
        .map(|saved| saved.workspace.clone())
        .collect();
    check_protected(&workspace, &others)?;
    std::fs::create_dir_all(&workspace)
        .with_context(|| format!("cannot create {}", workspace.display()))?;
    let workspace = std::fs::canonicalize(&workspace)
        .with_context(|| format!("cannot resolve {}", workspace.display()))?;
    // A symlink between the requested path and creation can still land in a
    // protected directory, so the resolved path is checked again.
    check_protected(&workspace, &others)?;
    if let Some(config) = configs.first_mut() {
        config.workspace = workspace;
    }

    Ok(())
}

/// Resolves a `--working-dir` override without creating it.
///
/// Service validation must not touch the filesystem: the service command
/// creates the directory only after every check passes.
#[cfg(target_os = "linux")]
fn resolve_workspace_override(
    config_directory: &std::path::Path,
    user_home: Option<&std::path::Path>,
    configs: &mut [Config],
    explicit_space: bool,
    paired: usize,
    workspace: Option<&std::path::Path>,
) -> Result<Option<PathBuf>> {
    let Some(workspace) = workspace else {
        return Ok(None);
    };
    refuse_workspace_override(explicit_space, paired, workspace)?;
    let workspace = pairing::normalized_workspace_path(workspace)?;
    let workspace = pairing::resolved_path(&workspace);
    pairing::refuse_service_workspaces(
        config_directory,
        user_home,
        std::slice::from_ref(&workspace),
    )?;
    if let Some(config) = configs.first_mut() {
        config.workspace = workspace.clone();
    }

    Ok(Some(workspace))
}

/// Refuses a `--working-dir` override that would be shared by several Spaces.
fn refuse_workspace_override(
    explicit_space: bool,
    paired: usize,
    workspace: &std::path::Path,
) -> Result<()> {
    // One directory cannot be the Workspace of several Spaces: each Bot folder
    // would be visible to every Space.
    if !explicit_space && paired > 1 {
        bail!(
            "this machine is paired with {} Spaces; pass --space with --working-dir to choose the \
             Space that gets {}",
            paired,
            workspace.display()
        );
    }

    Ok(())
}

/// Returns every saved Workspace with the selected Spaces' roots substituted.
///
/// The final overlap check covers the whole table, so a `--working-dir` override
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

/// The hard byte bound of one line on the Desktop shell's stdin control pipe.
const DESKTOP_STDIN_LINE_LIMIT: usize = 16 * 1024;

/// How many inbound Desktop control events may wait for their update task.
const DESKTOP_INBOUND_CAPACITY: usize = 64;

/// The stdin control pipe of a Desktop-managed daemon.
struct DesktopStdin {
    /// Progress events the shell writes on stdin, shared with every channel.
    inbound: Option<tokio::sync::broadcast::Sender<daemon::DesktopInboundEvent>>,
    /// Closed when the shell closes stdin and `NEHA_DESKTOP_STOP_ON_EOF=1`.
    closed: Option<tokio::sync::oneshot::Receiver<()>>,
    /// The newest desktop power fact the stdin reader observed.
    power: daemon::DesktopPowerCell,
}

/// Whether this process must read the Desktop shell's stdin control pipe.
fn reads_desktop_stdin(managed: bool, stop_on_eof: bool) -> bool {
    managed || stop_on_eof
}

/// Whether the Desktop shell asked this process to stop when its stdin closes.
fn stops_on_desktop_stdin_eof(value: Option<&std::ffi::OsStr>) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
}

/// Returns the stop receiver for a Space launched by the Desktop shell with
/// `NEHA_DESKTOP_STOP_ON_EOF=1`.
///
/// The shell closes stdin instead of force-killing on Windows; draining stdin
/// to EOF lets the Space run its normal drain path before exiting.
pub(crate) fn desktop_stdin_eof_signal() -> Option<tokio::sync::oneshot::Receiver<()>> {
    let stop_on_eof = std::env::var_os("NEHA_DESKTOP_STOP_ON_EOF");
    if !stops_on_desktop_stdin_eof(stop_on_eof.as_deref()) {
        return None;
    }
    let (closed, closed_rx) = tokio::sync::oneshot::channel();
    // A dedicated blocking read can outlive an OS signal. Keeping it off
    // Tokio's blocking pool lets the process exit even if stdin stays open.
    std::thread::spawn(move || {
        drain_stdin_to_eof(std::io::stdin().lock(), closed);
    });
    Some(closed_rx)
}

/// Drains a stop pipe until EOF, then signals the stop receiver.
fn drain_stdin_to_eof(mut input: impl std::io::Read, closed: tokio::sync::oneshot::Sender<()>) {
    let _ = std::io::copy(&mut input, &mut std::io::sink());
    let _ = closed.send(());
}

/// Starts the bounded Desktop stdin control loop when this is a Desktop
/// daemon, or when the shell asked the daemon to stop on EOF.
fn stdin_control_loop() -> DesktopStdin {
    let managed =
        std::env::var_os("NEHA_DESKTOP_MANAGED").as_deref() == Some(std::ffi::OsStr::new("1"));
    let stop_on_eof =
        stops_on_desktop_stdin_eof(std::env::var_os("NEHA_DESKTOP_STOP_ON_EOF").as_deref());
    if !reads_desktop_stdin(managed, stop_on_eof) {
        return DesktopStdin {
            inbound: None,
            closed: None,
            power: daemon::DesktopPowerCell::default(),
        };
    }
    let (inbound, _) = tokio::sync::broadcast::channel(DESKTOP_INBOUND_CAPACITY);
    let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
    let sender = inbound.clone();
    let power = daemon::DesktopPowerCell::from_environment(managed);
    let reader_power = power.clone();
    // A dedicated blocking read can outlive an OS signal. Keeping it off
    // Tokio's blocking pool lets the process exit even if stdin stays open.
    std::thread::spawn(move || {
        read_desktop_stdin(std::io::stdin().lock(), sender, closed_tx, reader_power);
    });
    DesktopStdin {
        // Without `NEHA_DESKTOP_MANAGED` nothing reads the inbound pipe, so
        // only a managed Desktop daemon exposes the sender.
        inbound: managed.then_some(inbound),
        closed: stop_on_eof.then_some(closed_rx),
        power,
    }
}

/// Reads bounded NDJSON lines from the Desktop shell until EOF.
///
/// A line longer than [`DESKTOP_STDIN_LINE_LIMIT`] is drained and dropped with
/// a warning instead of allocating without bound or ending the loop. EOF still
/// signals the stop receiver so `NEHA_DESKTOP_STOP_ON_EOF=1` behaves as before.
fn read_desktop_stdin<R: std::io::Read>(
    input: R,
    inbound: tokio::sync::broadcast::Sender<daemon::DesktopInboundEvent>,
    closed: tokio::sync::oneshot::Sender<()>,
    power: daemon::DesktopPowerCell,
) {
    use std::io::{BufRead as _, Read as _};

    let mut reader = std::io::BufReader::new(input);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = {
            let mut bounded = reader.by_ref().take(DESKTOP_STDIN_LINE_LIMIT as u64 + 1);
            match bounded.read_until(b'\n', &mut line) {
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::computer",
                        event = "computer.desktop.stdin_failed",
                        error_message = %error,
                        "the Desktop stdin control pipe could not be read"
                    );
                    break;
                }
            }
        };
        if read == 0 {
            break;
        }
        let has_newline = line.last() == Some(&b'\n');
        if line.len() > DESKTOP_STDIN_LINE_LIMIT {
            tracing::warn!(
                target: "neha::computer",
                event = "computer.desktop.stdin_overlong",
                limit_bytes = DESKTOP_STDIN_LINE_LIMIT,
                "discarded an overlong Desktop stdin line"
            );
            if !has_newline {
                drain_desktop_stdin_line(&mut reader);
            }
            continue;
        }
        let text = line.trim_ascii();
        if !text.is_empty() {
            match serde_json::from_slice::<daemon::DesktopInboundEvent>(text) {
                Ok(event) => {
                    power.observe(&event);
                    let _ = inbound.send(event);
                }
                Err(error) => {
                    tracing::warn!(
                        target: "neha::computer",
                        event = "computer.desktop.stdin_invalid",
                        error_message = %error,
                        "ignored an unreadable Desktop stdin line"
                    );
                }
            }
        }
        if !has_newline {
            break;
        }
    }
    let _ = closed.send(());
}

/// Drains the rest of an overlong line without storing it.
fn drain_desktop_stdin_line<R: std::io::BufRead>(reader: &mut R) {
    loop {
        let (newline, used) = {
            let available = match reader.fill_buf() {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return,
            };
            if available.is_empty() {
                return;
            }
            match available.iter().position(|&byte| byte == b'\n') {
                Some(index) => (true, index + 1),
                None => (false, available.len()),
            }
        };
        reader.consume(used);
        if newline {
            return;
        }
    }
}

/// Serves every selected Space until the User stops the daemon or every Space
/// has stopped serving this machine.
async fn supervise(
    mut tasks: tokio::task::JoinSet<Result<()>>,
    stop_tx: tokio::sync::watch::Sender<bool>,
    shutdown: &mut signals::Stop,
    eof: Option<tokio::sync::oneshot::Receiver<()>>,
) -> Result<()> {
    let total = tasks.len();
    let mut supervisor = Supervisor::new(total);
    let mut first_error: Option<anyhow::Error> = None;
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
                // Every Space task's answer is kept: a channel that stopped
                // with a managed tree still running must fail the stop.
                while let Some(joined) = tasks.join_next().await {
                    space_outcome(joined, &mut first_error);
                }
                return first_error.map_or(Ok(()), Err);
            }
            () = &mut eof => {
                tracing::info!(
                    target: "neha::computer",
                    event = "computer.stop",
                    reason = %signals::StopReason::Desktop,
                    "the Local Computer is stopping"
                );
                stop_tx.send_replace(true);
                // Every Space task's answer is kept: a channel that stopped
                // with a managed tree still running must fail the stop.
                while let Some(joined) = tasks.join_next().await {
                    space_outcome(joined, &mut first_error);
                }
                return first_error.map_or(Ok(()), Err);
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
            // A channel this daemon asked to stop is not a failure; a tree it
            // could not confirm ended still is.
            if neha_computer_daemon::daemon::stopped_by_request(&error) {
                return SpaceOutcome::Stopped;
            }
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::sync::Notify;

    use super::*;

    #[test]
    fn a_localhost_subdomain_is_loopback() {
        assert!(is_loopback_space_url("http://work.localhost:7337"));
        assert!(!is_loopback_space_url("http://work.example.com"));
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

    /// A 403 is a proxy refusal, not a revoked pairing; only a 401 counts as
    /// revoked when a Space's task ends.
    #[test]
    fn only_a_401_is_classified_as_revoked() {
        use tokio_tungstenite::tungstenite;

        let refused = |status| {
            let response = tungstenite::http::Response::builder()
                .status(status)
                .body(None)
                .unwrap();
            anyhow::Error::new(tungstenite::Error::Http(Box::new(response)))
        };
        let mut first_error = None;
        assert_eq!(
            space_outcome(Ok(Err(refused(403))), &mut first_error),
            SpaceOutcome::Failed
        );
        let mut first_error = None;
        assert_eq!(
            space_outcome(Ok(Err(refused(401))), &mut first_error),
            SpaceOutcome::Revoked
        );
    }

    /// In a multi-Space daemon, one Space's panic and one recoverable exit both
    /// restart that Space while the other Space keeps serving. A dead
    /// credential, by contrast, is not restarted.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_multi_space_daemon_restarts_a_failed_space_without_disturbing_the_other() {
        use neha::clock::{Clock as _, ManualClock};

        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let attempts = Arc::new(AtomicUsize::new(0));
        let serving = Arc::new(Notify::new());
        let other_serving = Arc::new(Notify::new());
        let clock = Arc::new(ManualClock::default());

        let failing = {
            let attempts = Arc::clone(&attempts);
            let serving = Arc::clone(&serving);
            let stop_rx = stop_rx.clone();
            let clock = Arc::clone(&clock) as Arc<dyn neha::clock::Clock>;
            tokio::spawn(async move {
                serve_with_restarts(stop_rx.clone(), clock, move || {
                    let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                    let serving = Arc::clone(&serving);
                    let mut stopped = stop_rx.clone();
                    async move {
                        match attempt {
                            0 => panic!("an unexpected channel panic"),
                            1 => Err(anyhow::anyhow!("the Space's proxy refused the channel")),
                            _ => {
                                serving.notify_one();
                                wait_for_stop(&mut stopped).await;
                                Ok(())
                            }
                        }
                    }
                })
                .await
            })
        };
        let healthy = {
            let other_serving = Arc::clone(&other_serving);
            let stop_rx = stop_rx.clone();
            let healthy_clock = Arc::new(ManualClock::default()) as Arc<dyn neha::clock::Clock>;
            tokio::spawn(async move {
                serve_with_restarts(stop_rx.clone(), healthy_clock, move || {
                    let other_serving = Arc::clone(&other_serving);
                    let mut stopped = stop_rx.clone();
                    async move {
                        other_serving.notify_one();
                        wait_for_stop(&mut stopped).await;
                        Ok(())
                    }
                })
                .await
            })
        };

        tokio::time::timeout(Duration::from_secs(5), other_serving.notified())
            .await
            .expect("the healthy Space keeps serving");

        // Attempt 0 panics -> first backoff is RESTART_MIN (1s).
        tokio::time::timeout(Duration::from_secs(5), clock.wait_for_registrations(1))
            .await
            .expect("the panicked Space arms its first restart backoff");
        assert_eq!(
            clock.next_monotonic_deadline(),
            Some(clock.monotonic_now() + RESTART_MIN)
        );
        clock.advance(RESTART_MIN);

        // Attempt 1 exits recoverably -> second backoff doubles to 2s.
        tokio::time::timeout(Duration::from_secs(5), clock.wait_for_registrations(2))
            .await
            .expect("the failed Space arms its doubled restart backoff");
        assert_eq!(
            clock.next_monotonic_deadline(),
            Some(clock.monotonic_now() + RESTART_MIN * 2)
        );
        clock.advance(RESTART_MIN * 2);

        tokio::time::timeout(Duration::from_secs(5), serving.notified())
            .await
            .expect("the failed Space is restarted and serves again");
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            3,
            "a panic and a recoverable exit each restart the Space"
        );
        assert!(
            !*stop_rx.borrow(),
            "the healthy Space was never asked to stop while its peer failed"
        );

        stop_tx.send_replace(true);
        let failing = tokio::time::timeout(Duration::from_secs(5), failing)
            .await
            .expect("the restarted Space stops")
            .expect("the Space task ends");
        assert!(failing.is_ok(), "{failing:?}");
        let healthy = tokio::time::timeout(Duration::from_secs(5), healthy)
            .await
            .expect("the healthy Space stops")
            .expect("the Space task ends");
        assert!(healthy.is_ok(), "{healthy:?}");
    }

    /// A 401 ends the Space without restarting it; the supervisor records the
    /// pairing as revoked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_dead_credential_is_not_restarted() {
        use tokio_tungstenite::tungstenite;

        let (_stop, stop_rx) = tokio::sync::watch::channel(false);
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_in = Arc::clone(&attempts);
        let clock = Arc::new(neha::clock::ManualClock::default());
        let error = serve_with_restarts(
            stop_rx,
            Arc::clone(&clock) as Arc<dyn neha::clock::Clock>,
            move || {
                attempts_in.fetch_add(1, Ordering::SeqCst);
                async move {
                    let response = tungstenite::http::Response::builder()
                        .status(401)
                        .body(None)
                        .unwrap();
                    Err(anyhow::Error::new(tungstenite::Error::Http(Box::new(
                        response,
                    ))))
                }
            },
        )
        .await
        .expect_err("a dead credential ends the Space");
        assert!(refused_credential(&error), "{error:#}");
        assert_eq!(attempts.load(Ordering::SeqCst), 1, "a 401 is not restarted");
        assert_eq!(clock.registrations(), 0, "a 401 never arms a backoff sleep");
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
        let mut first = daemon::MachineControl::with_lock_file(with_runtime);
        let mut second = daemon::MachineControl::with_lock_file(without_runtime);
        assert!(first.claim("https://a.example.com"));
        assert!(!second.claim("https://b.example.com"));
        first.release("https://a.example.com");
        assert!(second.claim("https://b.example.com"));
    }

    /// Writes a pairing table with the named Spaces and their Workspaces.
    fn write_pairing_table(pairing_directory: &Path, spaces: &[(&str, &Path)]) {
        std::fs::create_dir_all(pairing_directory).unwrap();
        let entries: Vec<serde_json::Value> = spaces
            .iter()
            .enumerate()
            .map(|(index, (url, workspace))| {
                serde_json::json!({
                    "space_key": url,
                    "space_url": url,
                    "computer": format!("01890a5d-ac96-774b-bcce-b302099a805{}", index + 7),
                    "token": format!("machine-token-{index}"),
                    "workspace": workspace,
                })
            })
            .collect();
        std::fs::write(
            pairing::config_path_in(pairing_directory),
            serde_json::json!({ "version": 2, "spaces": entries }).to_string(),
        )
        .unwrap();
    }

    #[test]
    fn a_workspace_check_refuses_another_spaces_workspace_before_creation() {
        let directory = tempfile::tempdir().unwrap();
        let pairing_directory = directory.path().join("pairing");
        let first = directory.path().join("spaces/first");
        let second = directory.path().join("spaces/second");
        write_pairing_table(
            &pairing_directory,
            &[
                ("https://a.example.com", &first),
                ("https://b.example.com", &second),
            ],
        );
        let expected = pairing_directory.clone();
        let store = workspace_store_for(&pairing_directory, "https://a.example.com", move || {
            Ok(expected.clone())
        });

        // A candidate inside another Space's Workspace is refused before the
        // daemon creates anything.
        let nested = second.join("nested");
        let error = store.check(&nested).unwrap_err();
        assert!(
            error.contains("another Space's working directory"),
            "{error}"
        );
        assert!(!nested.exists(), "the check creates no directory");

        // A candidate clear of every paired Workspace passes.
        let moved = directory.path().join("spaces/moved");
        store.check(&moved).unwrap();
    }

    #[test]
    fn a_workspace_check_passes_when_the_space_is_alone() {
        let directory = tempfile::tempdir().unwrap();
        let pairing_directory = directory.path().join("pairing");
        let only = directory.path().join("spaces/only");
        write_pairing_table(&pairing_directory, &[("https://a.example.com", &only)]);
        let expected = pairing_directory.clone();
        let store = workspace_store_for(&pairing_directory, "https://a.example.com", move || {
            Ok(expected.clone())
        });

        store.check(&directory.path().join("spaces/moved")).unwrap();
    }

    #[test]
    fn a_workspace_check_refuses_a_changed_configuration_directory() {
        let directory = tempfile::tempdir().unwrap();
        let pairing_directory = directory.path().join("pairing");
        let elsewhere = directory.path().join("elsewhere");
        std::fs::create_dir_all(&pairing_directory).unwrap();
        let store = workspace_store_for(&pairing_directory, "https://a.example.com", move || {
            Ok(elsewhere.clone())
        });
        let candidate = directory.path().join("workspace");
        let error = store.check(&candidate).unwrap_err();
        assert!(error.contains("configuration directory changed"), "{error}");
        let error = store.persist(&candidate).unwrap_err();
        assert!(error.contains("configuration directory changed"), "{error}");

        // The production store compares against this process's resolved
        // configuration directory, which no temporary directory names.
        let store = workspace_store(&pairing_directory, "https://a.example.com");
        let error = store.check(&candidate).unwrap_err();
        assert!(error.contains("configuration directory changed"), "{error}");
    }

    #[test]
    fn the_limit_hook_persists_one_space_and_restores_the_default_shape() {
        let directory = tempfile::tempdir().unwrap();
        let pairing_directory = directory.path().join("pairing");
        let first = directory.path().join("spaces/first");
        let second = directory.path().join("spaces/second");
        write_pairing_table(
            &pairing_directory,
            &[
                ("https://a.example.com", &first),
                ("https://b.example.com", &second),
            ],
        );
        let expected = pairing_directory.clone();
        let store = workspace_store_for(&pairing_directory, "https://a.example.com", move || {
            Ok(expected.clone())
        });

        store.persist_max_background_processes(25).unwrap();
        let saved =
            pairing::Pairings::load_from(&pairing::config_path_in(&pairing_directory)).unwrap();
        assert_eq!(
            saved
                .spaces()
                .iter()
                .find(|space| space.space_key == "https://a.example.com")
                .unwrap()
                .max_background_processes,
            25
        );
        assert_eq!(
            saved
                .spaces()
                .iter()
                .find(|space| space.space_key == "https://b.example.com")
                .unwrap()
                .max_background_processes,
            neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER
        );
        let raw: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(pairing::config_path_in(&pairing_directory)).unwrap(),
        )
        .unwrap();
        assert_eq!(raw["spaces"][0]["max_background_processes"], 25);

        store
            .persist_max_background_processes(
                neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
            )
            .unwrap();
        let raw: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(pairing::config_path_in(&pairing_directory)).unwrap(),
        )
        .unwrap();
        assert!(
            raw["spaces"][0].get("max_background_processes").is_none(),
            "the default limit returns the record to its omitted shape: {raw}"
        );
    }

    fn saved_config(key: &str, url: &str, computer: &str, workspace: &Path) -> Config {
        Config {
            space_key: key.to_owned(),
            space_url: url.to_owned(),
            computer: computer.to_owned(),
            token: "machine-token".to_owned(),
            workspace: workspace.to_path_buf(),
            max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
            trust_space_builds: false,
            direct: None,
            bridge: None,
            max_background_processes_pinned: false,
        }
    }

    #[tokio::test]
    async fn only_direct_configs_get_a_bridge_and_an_unusable_target_refuses() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().join("ws");
        let mut plain = saved_config(
            "https://space.example.com",
            "https://space.example.com",
            "01890a5d-ac96-774b-bcce-b302099a8057",
            &workspace,
        );
        let mut configs = vec![plain.clone()];
        let bridges = start_direct_bridges(&mut configs).await.unwrap();
        assert!(bridges.is_empty());
        assert_eq!(configs[0], plain, "a non-direct Config is left untouched");

        // A saved direct target that cannot be dialed is refused before any
        // bridge starts and before the daemon's URL is rewritten.
        let canonical = "https://peer.p2p.neha.invalid";
        plain.space_key = canonical.to_owned();
        plain.space_url = canonical.to_owned();
        plain.direct = Some(daemon::DirectTarget {
            endpoint_id: "not-an-endpoint".to_owned(),
            hints: Vec::new(),
            relay_url: None,
            ca_sha256: None,
            qad_port: None,
            relay_token: None,
            cookie_name: None,
            space_id: None,
            space_address: None,
            space_name: None,
        });
        let mut configs = vec![plain.clone()];
        let error = match start_direct_bridges(&mut configs).await {
            Ok(_) => panic!("an unusable direct target must refuse"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("not usable") && error.contains(canonical),
            "{error}"
        );
        assert_eq!(configs[0], plain);
        assert!(configs[0].bridge.is_none());
    }

    #[test]
    fn desktop_origin_assertion_refuses_wrong_port_wrong_space_and_unselected_multi_pairing() {
        let dir = tempfile::tempdir().unwrap();
        let ws_a = dir.path().join("ws-a");
        let ws_b = dir.path().join("ws-b");

        // A single pairing on another port is refused (both IPv4 loopback and
        // `.localhost` subdomain).
        let single_ip = saved_config(
            "http://127.0.0.1:8002",
            "http://127.0.0.1:8002",
            "01890a5d-ac96-774b-bcce-b302099a8057",
            &ws_a,
        );
        let mut pairings = Pairings::default();
        pairings.upsert(single_ip.clone());
        let error = assert_desktop_origin(&[single_ip], &pairings, "http://127.0.0.1:8001")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("pairing belongs to another Space"),
            "{error}"
        );

        let single_local = saved_config(
            "http://neha-0123456789abcdef.localhost",
            "http://neha-0123456789abcdef.localhost:7337",
            "01890a5d-ac96-774b-bcce-b302099a8057",
            &ws_a,
        );
        let mut local_pairings = Pairings::default();
        local_pairings.upsert(single_local.clone());
        let error = assert_desktop_origin(
            std::slice::from_ref(&single_local),
            &local_pairings,
            "http://neha-0123456789abcdef.localhost:7444",
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("pairing belongs to another Space")
                && error.contains("paired with 1 Space")
                && error.contains("--space"),
            "{error}"
        );
        // Exact origin match succeeds.
        assert_desktop_origin(
            &[single_local],
            &local_pairings,
            "http://neha-0123456789abcdef.localhost:7337",
        )
        .unwrap();

        // Several pairings without `--space` are refused even when the desktop
        // origin matches one of them: the env var is an assertion, not a selector.
        let first = saved_config(
            "https://a.example.com",
            "https://a.example.com",
            "01890a5d-ac96-774b-bcce-b302099a8057",
            &ws_a,
        );
        let second = saved_config(
            "https://b.example.com",
            "https://b.example.com",
            "01890a5d-ac96-774b-bcce-b302099a8058",
            &ws_b,
        );
        let mut multi = Pairings::default();
        multi.upsert(first.clone());
        multi.upsert(second.clone());
        let error =
            assert_desktop_origin(&[first.clone(), second], &multi, "https://a.example.com")
                .unwrap_err()
                .to_string();
        assert!(
            error.contains("paired with 2 Spaces") && error.contains("pass --space"),
            "{error}"
        );
        // Selecting that one Space with `--space` satisfies the assertion.
        assert_desktop_origin(&[first], &multi, "https://a.example.com").unwrap();

        assert_eq!(desktop_space_url_from(None).unwrap(), None);
        assert_eq!(
            desktop_space_url_from(Some(std::ffi::OsStr::new("https://a.example.com/"))).unwrap(),
            Some("https://a.example.com".to_owned())
        );
    }

    #[test]
    fn pairings_formatting_and_unpair_forgets_only_one_space() {
        let dir = tempfile::tempdir().unwrap();
        let table = dir.path().join("computer.json");
        let first_ws = dir.path().join("first");
        let second_ws = dir.path().join("second");
        let first = saved_config(
            "https://a.example.com",
            "https://a.example.com",
            "01890a5d-ac96-774b-bcce-b302099a8057",
            &first_ws,
        );
        let second = saved_config(
            "http://neha-0123456789abcdef.localhost",
            "http://neha-0123456789abcdef.localhost:7337",
            "01890a5d-ac96-774b-bcce-b302099a8058",
            &second_ws,
        );

        assert!(format_pairings(None).contains("not paired with any Space"));
        assert!(format_pairings(Some(&Pairings::default())).contains("not paired with any Space"));

        Pairings::update_at(&table, |saved| {
            saved.upsert(first.clone());
            saved.upsert(second.clone());
            Ok(())
        })
        .unwrap();
        let loaded = Pairings::load_from(&table).unwrap();
        let listing = format_pairings(Some(&loaded));
        assert!(listing.contains("https://a.example.com"), "{listing}");
        assert!(
            listing.contains("http://neha-0123456789abcdef.localhost:7337"),
            "{listing}"
        );
        assert!(
            listing.contains("01890a5d-ac96-774b-bcce-b302099a8057"),
            "{listing}"
        );
        assert!(
            listing.contains("01890a5d-ac96-774b-bcce-b302099a8058"),
            "{listing}"
        );
        assert!(listing.contains(first_ws.to_str().unwrap()), "{listing}");

        // Unpairing one Space leaves the other pairing untouched and private.
        let removed = unpair_at(&table, "https://a.example.com").unwrap();
        assert_eq!(removed.computer, "01890a5d-ac96-774b-bcce-b302099a8057");
        assert_eq!(removed.space_url, "https://a.example.com");
        let after = Pairings::load_from(&table).unwrap();
        assert_eq!(after.spaces().len(), 1);
        assert_eq!(
            after.spaces()[0].space_key,
            "http://neha-0123456789abcdef.localhost"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&table).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "the saved pairings stay private");
        }

        // An unknown Space is refused and leaves the table unchanged.
        let error = unpair_at(&table, "https://missing.example.com")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("no Local Computer pairing matches https://missing.example.com"),
            "{error}"
        );
        assert_eq!(Pairings::load_from(&table).unwrap().spaces().len(), 1);
    }

    #[test]
    fn workspace_override_refuses_multi_space_overlap_and_protected_dirs_before_creation() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        let first_ws = dir.path().join("first-workspace");
        let second_ws = dir.path().join("second-workspace");
        let one_ws = dir.path().join("one-workspace");

        // Refusing one `--working-dir` for every paired Space without `--space`.
        let error = refuse_workspace_override(false, 2, &one_ws)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("this machine is paired with 2 Spaces")
                && error.contains("--space with --working-dir"),
            "{error}"
        );
        refuse_workspace_override(true, 2, &one_ws).unwrap();
        refuse_workspace_override(false, 1, &one_ws).unwrap();

        // Selecting one Space cannot override its workspace onto another pairing's root.
        let first = saved_config(
            "https://a.example.com",
            "https://a.example.com",
            "01890a5d-ac96-774b-bcce-b302099a8057",
            &first_ws,
        );
        let second = saved_config(
            "https://b.example.com",
            "https://b.example.com",
            "01890a5d-ac96-774b-bcce-b302099a8058",
            &second_ws,
        );
        let mut pairings = Pairings::default();
        pairings.upsert(first.clone());
        pairings.upsert(second);
        let mut selected = vec![first.clone()];
        let error = apply_workspace_with(
            &mut selected,
            &pairings,
            true,
            2,
            Some(second_ws.clone()),
            |workspace, others| {
                pairing::refuse_protected_workspace_in(&config_dir, workspace, others)
            },
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("is used by more than one Space"), "{error}");

        // Whole-table validation also catches an overlapping substituted root.
        let mut substituted = first;
        substituted.workspace = second_ws;
        let table = pairing_table_workspaces(&pairings, &[substituted]);
        let error = refuse_workspaces(&config_dir, &table)
            .unwrap_err()
            .to_string();
        assert!(error.contains("is used by more than one Space"), "{error}");

        // A protected explicit `--working-dir` is refused before `create_dir_all` creates it.
        let inside_config = config_dir.join("chosen-workspace");
        let error = apply_workspace_with(
            &mut selected,
            &pairings,
            true,
            2,
            Some(inside_config.clone()),
            |workspace, others| {
                pairing::refuse_protected_workspace_in(&config_dir, workspace, others)
            },
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("the Computer's configuration directory"),
            "{error}"
        );
        assert!(
            !inside_config.exists(),
            "a refused explicit Workspace is not created"
        );
    }

    #[test]
    fn unpair_removes_pending_update_record_only_for_the_unpaired_space() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let ws_a = dir.path().join("ws-a");
        let ws_b = dir.path().join("ws-b");
        write_pairing_table(
            &home,
            &[
                ("https://a.example.com", &ws_a),
                ("https://b.example.com", &ws_b),
            ],
        );
        let pending_file = home.join("update-pending.json");
        let pending_json = serde_json::json!({
            "request_id": "update-a",
            "space_key": "https://a.example.com",
            "from_version": "2026.12.1",
            "to_version": "2027.1.1",
            "backup_path": "/opt/neha/neha.prev",
            "rolled_back": false,
        });
        std::fs::write(&pending_file, pending_json.to_string()).unwrap();

        let table = pairing::config_path_in(&home);
        // Unpairing Space B leaves Space A's pending update intact.
        unpair_at(&table, "https://b.example.com").unwrap();
        assert!(pending_file.exists());

        // Unpairing Space A clears its pending update record.
        unpair_at(&table, "https://a.example.com").unwrap();
        assert!(!pending_file.exists());
    }

    #[test]
    fn desktop_remote_install_overlong_stdin_line_ignored_and_eof_stops() {
        use neha::computer::UpdateStage;

        use super::{DESKTOP_STDIN_LINE_LIMIT, read_desktop_stdin, reads_desktop_stdin};

        assert!(reads_desktop_stdin(true, false));
        assert!(reads_desktop_stdin(false, true));
        assert!(reads_desktop_stdin(true, true));
        assert!(!reads_desktop_stdin(false, false));

        let mut input = Vec::new();
        input.extend(std::iter::repeat_n(b'x', DESKTOP_STDIN_LINE_LIMIT + 64));
        input.push(b'\n');
        input.extend_from_slice(
            br#"{"event":"desktop_update_progress","request_id":"update-1","stage":"downloading","progress_pct":42}"#,
        );
        input.push(b'\n');
        // An overlong final line without a newline is also drained at EOF.
        input.extend(std::iter::repeat_n(b'y', DESKTOP_STDIN_LINE_LIMIT + 1));

        let (inbound, mut received) = tokio::sync::broadcast::channel(8);
        let (closed, closed_rx) = tokio::sync::oneshot::channel();
        read_desktop_stdin(
            std::io::Cursor::new(input),
            inbound,
            closed,
            daemon::DesktopPowerCell::default(),
        );

        assert!(
            closed_rx.blocking_recv().is_ok(),
            "EOF still signals the stop receiver"
        );
        let event = received
            .try_recv()
            .expect("the valid progress line survived the overlong line");
        assert_eq!(
            event,
            daemon::DesktopInboundEvent::DesktopUpdateProgress {
                request_id: "update-1".to_owned(),
                stage: UpdateStage::Downloading,
                progress_pct: Some(42),
                message: None,
            }
        );
        assert!(
            received.try_recv().is_err(),
            "overlong lines are discarded, not parsed"
        );
    }
    #[test]
    fn desktop_power_events_update_the_shared_power_fact_without_a_subscriber() {
        use neha::computer::DesktopPowerState;

        use super::read_desktop_stdin;

        let (inbound, receiver) = tokio::sync::broadcast::channel(8);
        drop(receiver);
        let power = daemon::DesktopPowerCell::new(Some(DesktopPowerState::default()));
        let (closed, _closed_rx) = tokio::sync::oneshot::channel();
        read_desktop_stdin(
            std::io::Cursor::new(
                br#"{"event":"desktop_power","keep_awake":true,"prevent_auto_lock":true}"#,
            ),
            inbound,
            closed,
            power.clone(),
        );
        assert_eq!(
            power.get(),
            Some(DesktopPowerState {
                keep_awake: true,
                prevent_auto_lock: true,
            })
        );
    }

    #[test]
    fn desktop_stdin_eof_signal_drains_to_eof_and_only_when_requested() {
        use super::{drain_stdin_to_eof, stops_on_desktop_stdin_eof};

        assert!(stops_on_desktop_stdin_eof(Some(std::ffi::OsStr::new("1"))));
        assert!(!stops_on_desktop_stdin_eof(None));
        assert!(!stops_on_desktop_stdin_eof(Some(std::ffi::OsStr::new("0"))));

        let (closed, closed_rx) = tokio::sync::oneshot::channel();
        drain_stdin_to_eof(
            std::io::Cursor::new(b"ignored stop-pipe bytes\n".to_vec()),
            closed,
        );
        assert!(
            closed_rx.blocking_recv().is_ok(),
            "EOF signals the Desktop stop receiver"
        );
    }
}
