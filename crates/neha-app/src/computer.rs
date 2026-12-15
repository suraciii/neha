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

pub use pairing::pair;
use pairing::{
    Pairings, denied_paths, hidden_roots, refuse_older_pairing, refuse_workspaces, same_origin,
    usable_token,
};
pub(crate) use pairing::{
    cli_session_name, credential_path, display_pairing_code, migrate_legacy_credential,
};

use std::path::PathBuf;

use neha_computer::daemon::{self, Config, MachineControls, config_directory, refused_credential};
pub(crate) use neha_computer::daemon::{is_loopback_space_url, normalized_any_space_url};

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
use neha::diagnostics::scrub_error;

use neha_computer::signals;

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
            pairing::normalized(config).with_context(|| {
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
    // paths are the same for each channel: the file tools refuse them, so a
    // model cannot rewrite a channel credential or the Space's record.
    let hidden = hidden_roots()?;
    let denied = denied_paths()?;
    // The machine's one physical screen has one controller, whichever Space
    // asks. All channels share this gate, and its file lock also excludes a
    // second `run --space` process; Workspaces and credentials stay separate.
    let machine_controls: MachineControls = daemon::machine_controls(machine_control_lock_path()?);
    let (stop_tx, _) = tokio::sync::watch::channel(false);
    let mut shutdown = signals::Stop::install().context("cannot listen for a stop signal")?;
    let mut tasks = tokio::task::JoinSet::new();
    for config in configs {
        let hidden = hidden.clone();
        let denied = denied.clone();
        let stopped = stop_tx.subscribe();
        let machine = machine_controls.clone();
        tasks.spawn(async move {
            daemon::serve_space(config, false, hidden, denied, stopped, Some(machine)).await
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
        &mut configs,
        space.is_some(),
        pairings.spaces().len(),
        workspace,
    )?;
    refuse_workspaces(
        config_directory,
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
    refuse_workspace_override(explicit_space, paired, &workspace)?;
    std::fs::create_dir_all(&workspace)
        .with_context(|| format!("cannot create {}", workspace.display()))?;
    let workspace = std::fs::canonicalize(&workspace)
        .with_context(|| format!("cannot resolve {}", workspace.display()))?;
    if let Some(config) = configs.first_mut() {
        config.workspace = workspace;
    }

    Ok(())
}

/// Resolves a `--workspace` override without creating it.
///
/// Service validation must not touch the filesystem: the service command
/// creates the directory only after every check passes.
#[cfg(target_os = "linux")]
fn resolve_workspace_override(
    configs: &mut [Config],
    explicit_space: bool,
    paired: usize,
    workspace: Option<&std::path::Path>,
) -> Result<Option<PathBuf>> {
    let Some(workspace) = workspace else {
        return Ok(None);
    };
    refuse_workspace_override(explicit_space, paired, workspace)?;
    let workspace = pairing::resolved_path(workspace);
    if let Some(config) = configs.first_mut() {
        config.workspace = workspace.clone();
    }

    Ok(Some(workspace))
}

/// Refuses a `--workspace` override that would be shared by several Spaces.
fn refuse_workspace_override(
    explicit_space: bool,
    paired: usize,
    workspace: &std::path::Path,
) -> Result<()> {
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
            if neha_computer::daemon::stopped_by_request(&error) {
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

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    //! Fixtures and accessors the integration tests need from inside the daemon.
    //!
    //! Anything the moved daemon owns is re-exported from
    //! `neha_computer::daemon::test_support`; what stays here is the Local
    //! Computer's pairing table and its paths.

    use std::path::{Path, PathBuf};

    use neha_computer::daemon::test_support as daemon_fixtures;
    use neha_computer::daemon::{self, Config};
    use neha_computer::{DeviceFrame, HostFrame, LocalRuntime};

    use crate::client::Credential;

    use super::pairing::{self, FoundTicket, Ticket};

    pub use daemon_fixtures::{
        TestControls, TestRuntimes, TestSocket, control, control_generation, control_held,
        control_is_held, control_released, controls, decode_bytes, empty_runtimes, encode_bytes,
        folder_for, refused_by_proxy, refused_credential, runtimes_is_empty, runtimes_len,
        runtimes_with, socket_url, write_receipt,
    };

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
            pairing::save_config(&self.0, path)
        }
    }

    /// Builds the saved pairing the daemon fixtures pair with.
    pub fn config(workspace: PathBuf) -> TestConfig {
        TestConfig(daemon_fixtures::config(workspace))
    }

    /// Loads the pairing saved at one path.
    pub fn load_config(path: &Path) -> anyhow::Result<TestConfig> {
        pairing::load_one(path).map(TestConfig)
    }

    /// Answers one frame from the Space.
    ///
    /// A fixture runs no screen, so a Bot's commands carry no display.
    pub async fn execute_frame(
        config: &TestConfig,
        hidden: &[PathBuf],
        denied: &[PathBuf],
        runtimes: &TestRuntimes,
        current: &std::sync::Mutex<Option<std::sync::Arc<LocalRuntime>>>,
        frame: HostFrame,
    ) -> DeviceFrame {
        daemon_fixtures::execute_frame(&config.0, hidden, denied, runtimes, current, frame).await
    }

    /// Answers one frame as a worker's channel would.
    pub async fn execute_worker_frame(
        config: &TestConfig,
        runtimes: &TestRuntimes,
        current: &std::sync::Mutex<Option<std::sync::Arc<LocalRuntime>>>,
        frame: HostFrame,
    ) -> DeviceFrame {
        daemon_fixtures::execute_worker_frame(&config.0, runtimes, current, frame).await
    }

    /// Answers one frame as a worker whose screen one session holds.
    pub async fn execute_worker_frame_controlled(
        config: &TestConfig,
        runtimes: &TestRuntimes,
        current: &std::sync::Mutex<Option<std::sync::Arc<LocalRuntime>>>,
        controls: &TestControls,
        frame: HostFrame,
    ) -> DeviceFrame {
        daemon_fixtures::execute_worker_frame_controlled(
            &config.0, runtimes, current, controls, frame,
        )
        .await
    }

    /// Serves one connected channel until it ends or fails.
    pub async fn serve_channel(
        config: &TestConfig,
        hidden: &[PathBuf],
        denied: &[PathBuf],
        socket: TestSocket,
        runtimes: TestRuntimes,
    ) -> anyhow::Result<()> {
        // The real daemon keeps one manager across reconnects, and a restarted
        // daemon gets a new random boot id. This fixture serves one connection
        // per daemon lifetime, so a per-call counter stands in for that boot
        // id: two fixture daemons must never mint the same session id.
        static FIXTURE_DAEMON: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let generation = FIXTURE_DAEMON.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let processes = std::sync::Arc::new(neha_computer::ProcessManager::with_scope(format!(
            "{}-test-{generation}",
            config.0.computer
        )));
        daemon_fixtures::serve_channel(&config.0, hidden, denied, socket, runtimes, processes).await
    }

    /// Returns the configuration directory for known environment values.
    pub fn config_directory_from(
        neha_computer_home: Option<PathBuf>,
        xdg_config_home: Option<PathBuf>,
        user_home: Option<PathBuf>,
    ) -> anyhow::Result<PathBuf> {
        daemon::config_directory_from(neha_computer_home, xdg_config_home, user_home)
    }

    /// Returns the standard per-user configuration directory.
    pub fn standard_config_directory(
        xdg_config_home: Option<PathBuf>,
        user_home: Option<PathBuf>,
    ) -> Option<PathBuf> {
        daemon::standard_config_directory(xdg_config_home, user_home)
    }

    /// Returns the Workspace root a newly paired Space gets.
    pub fn space_workspace_from(
        user_home: Option<PathBuf>,
        space_key: &str,
    ) -> anyhow::Result<PathBuf> {
        pairing::space_workspace_from(user_home, space_key)
    }

    /// Refuses to work while a pairing from the old default exists.
    pub fn refuse_older_pairing_from(user_home: Option<&Path>) -> anyhow::Result<()> {
        pairing::refuse_older_pairing_from(user_home)
    }

    /// Refuses a Workspace and the configuration directory that contains each
    /// other.
    pub fn refuse_workspace(config_directory: &Path, workspace: &Path) -> anyhow::Result<()> {
        pairing::refuse_workspace(config_directory, workspace)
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
        pairing::parse_ticket(text).map(TestTicket)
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
        pairing::found_tickets(standard_config)
            .into_iter()
            .map(TestFoundTicket)
            .collect()
    }

    /// Chooses the one ticket to pair with, or refuses an ambiguous choice.
    pub fn choose_ticket(
        found: Vec<TestFoundTicket>,
        target: Option<&str>,
    ) -> anyhow::Result<Option<TestFoundTicket>> {
        pairing::choose_ticket(found.into_iter().map(|found| found.0).collect(), target)
            .map(|chosen| chosen.map(TestFoundTicket))
    }

    /// Returns the credential path for known environment values.
    pub fn credential_path_from(
        neha_credential: Option<PathBuf>,
        xdg_config_home: Option<PathBuf>,
        user_home: Option<PathBuf>,
        cwd: &Path,
    ) -> anyhow::Result<PathBuf> {
        pairing::credential_path_from(neha_credential, xdg_config_home, user_home, cwd)
    }

    /// Removes a session credential written by the old cwd-relative resolver.
    pub fn migrate_legacy_credential_for(
        cwd: &Path,
        neha_credential: Option<PathBuf>,
        xdg_config_home: Option<PathBuf>,
        user_home: Option<PathBuf>,
    ) -> anyhow::Result<()> {
        pairing::migrate_legacy_credential_for(cwd, neha_credential, xdg_config_home, user_home)
    }

    /// Returns the path the old cwd-relative resolver wrote the credential at.
    pub fn legacy_relative_credential_path(
        cwd: &Path,
        neha_credential: Option<&Path>,
        xdg_config_home: Option<&Path>,
    ) -> Option<PathBuf> {
        pairing::legacy_relative_credential_path(cwd, neha_credential, xdg_config_home)
    }

    /// Returns the directories the sandbox hides from a Bot.
    pub fn hidden_roots_for(
        config_directory: PathBuf,
        standard_config: Option<PathBuf>,
        credential: &Path,
    ) -> anyhow::Result<Vec<PathBuf>> {
        pairing::hidden_roots_for(config_directory, standard_config, credential)
    }

    /// Returns the credential and pairing files a Bot must not read.
    pub fn denied_paths_from(
        config_path: Option<PathBuf>,
        credential_path: PathBuf,
        standard_config: Option<PathBuf>,
    ) -> Vec<PathBuf> {
        pairing::denied_paths_from(config_path, credential_path, standard_config)
    }

    /// The normalized Space URL a machine may pair with, or why it may not.
    pub fn normalized_space_url(url: &str) -> anyhow::Result<String> {
        daemon::normalized_space_url(url)
    }

    /// Returns a Space origin that may be reached over the network.
    pub fn normalized_any_space_url(url: &str) -> anyhow::Result<String> {
        daemon::normalized_any_space_url(url)
    }

    /// Returns whether an origin names the Space on this machine.
    pub fn is_loopback_space_url(origin: &str) -> bool {
        daemon::is_loopback_space_url(origin)
    }

    /// Returns the name this machine reports to a Space.
    pub fn machine_name() -> String {
        pairing::machine_name()
    }

    /// Returns the machine and terminal name a CLI Session shows.
    pub fn cli_session_name() -> String {
        pairing::cli_session_name()
    }

    /// Shows a pairing code the way a User types it.
    pub fn display_pairing_code(code: &str) -> String {
        pairing::display_pairing_code(code)
    }

    /// Waits for approval of one remote pairing, retrying transient polls.
    pub async fn wait_for_remote_approval(
        space_url: &str,
        started: &crate::client::StartedPairing,
        poll_secret: &str,
    ) -> anyhow::Result<String> {
        pairing::wait_for_remote_approval(space_url, started, poll_secret).await
    }

    /// The saved session's Space URL, when the session is usable for pairing.
    pub fn saved_session_origin(credential: Option<&Credential>) -> anyhow::Result<Option<String>> {
        pairing::saved_session_origin(credential)
    }

    /// Returns a saved session origin only when it is this machine's Space.
    pub fn local_session_origin(saved: Option<&str>) -> Option<String> {
        pairing::local_session_origin(saved)
    }

    /// Refuses a ticket that names another Space.
    pub fn check_ticket_space(ticket_url: &str, space: &str) -> anyhow::Result<()> {
        pairing::check_ticket_space(ticket_url, space)
    }

    /// Refuses a saved session that names another Space.
    pub fn check_saved_origin(space: &str, saved: &str) -> anyhow::Result<()> {
        pairing::check_saved_origin(space, saved)
    }

    /// Whether two Space URLs name the same origin.
    pub fn same_origin(left: &str, right: &str) -> anyhow::Result<bool> {
        pairing::same_origin(left, right)
    }

    /// Whether pairing may go ahead: a terminal or an explicit yes.
    pub fn confirmation_needed(yes: bool, interactive: bool) -> anyhow::Result<bool> {
        pairing::confirmation_needed(yes, interactive)
    }

    /// Whether an answer means yes.
    pub fn answer_is_yes(answer: &str) -> bool {
        pairing::answer_is_yes(answer)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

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
        let mut first = daemon::MachineControl::with_lock_file(with_runtime);
        let mut second = daemon::MachineControl::with_lock_file(without_runtime);
        assert!(first.claim("https://a.example.com"));
        assert!(!second.claim("https://b.example.com"));
        first.release("https://a.example.com");
        assert!(second.claim("https://b.example.com"));
    }
}
