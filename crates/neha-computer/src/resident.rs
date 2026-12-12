//! Runtime selection and File transfers for a resident Computer.
//!
//! The daemon owns the channel, pairing, screens, and cancellation. This module
//! owns the rules that turn one Bot's access into an opened runtime: the
//! workspace folder, the cached base, the per-run access, and the narrower
//! runtime a Space-selected File delivery uses.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use neha::id::Id;

use crate::LocalRuntime;
use crate::action::ComputerRuntime as _;
use crate::channel::AccessFrame;
use crate::local::ReadIsolation;

/// What makes one cached runtime different from another: a base runtime holds
/// the Bot's opened folder and, for a granted Bot, the sandboxed mode, and it
/// is kept across reconnects.
///
/// It holds no grant and no run directory: those are opened for each request,
/// so a directory archived and rebuilt between two runs is never served through
/// an older descriptor.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RuntimeKey {
    /// The Bot whose folder the base opened.
    pub bot: String,
    /// Whether the base was opened without the granted mode's fence.
    pub full_access: bool,
}

/// The runtime bases kept for one channel, by Bot and access model.
pub type Runtimes = Arc<Mutex<HashMap<RuntimeKey, Arc<LocalRuntime>>>>;

/// Applies a Windows Local Action's owner snapshot before dispatching the action.
/// This also covers screen actions, which run without opening a Bot runtime.
#[cfg(windows)]
pub fn reconcile_action_grants(
    workspace: &Path,
    bot: &str,
    access: &AccessFrame,
) -> Result<(), String> {
    if let Some(current) = &access.current_grants {
        crate::local::reconcile_grants(&folder_for(workspace, bot)?, current);
    }
    if let Some(current) = &access.current_read_grants {
        crate::local::reconcile_read_grants(&folder_for(workspace, bot)?, current);
    }
    Ok(())
}

/// Opens the managed runtime a Hosted worker uses for one Bot.
pub fn worker_base(workspace: &Path, bot: &str) -> Result<LocalRuntime, String> {
    let folder = folder_for(workspace, bot)?;
    std::fs::create_dir_all(&folder)
        .map_err(|error| format!("cannot create {}: {error}", folder.display()))?;
    LocalRuntime::worker(workspace).map_err(|error| error.to_string())
}

/// Opens a Hosted worker run in the Bot's directory.
fn worker_runtime(workspace: &Path, bot: &str) -> Result<Arc<LocalRuntime>, String> {
    let folder = folder_for(workspace, bot)?;
    std::fs::create_dir_all(&folder)
        .map_err(|error| format!("cannot create {}: {error}", folder.display()))?;
    let runtime = LocalRuntime::worker(workspace).map_err(|error| error.to_string())?;
    runtime
        .with_working_dir(&folder.to_string_lossy())
        .map(Arc::new)
        .map_err(|error| error.to_string())
}

/// Returns the runtime for one action, in either a worker or a Local daemon.
#[allow(clippy::too_many_arguments)]
pub fn bot_runtime(
    workspace: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    isolation: &ReadIsolation,
    runtimes: &Runtimes,
    bot: &str,
    access: &AccessFrame,
    working_dir: Option<&str>,
    worker: bool,
) -> Result<Arc<LocalRuntime>, String> {
    if worker {
        return worker_runtime(workspace, bot);
    }
    machine(
        workspace,
        hidden,
        denied,
        isolation,
        runtimes,
        bot,
        access,
        working_dir,
    )
}

/// Returns this Bot's runtime with one request's access and run directory.
///
/// `working_dir` is the directory the run works in. Without full access it is
/// also that run's one-off write root, so the shell may write there and a
/// relative file path resolves against it. The access-specific directories are
/// opened here for this request only; the cached base holds none of them.
#[allow(clippy::too_many_arguments)]
fn machine(
    workspace: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    isolation: &ReadIsolation,
    runtimes: &Runtimes,
    bot: &str,
    access: &AccessFrame,
    working_dir: Option<&str>,
) -> Result<Arc<LocalRuntime>, String> {
    let base = machine_base(
        workspace,
        hidden,
        denied,
        isolation,
        runtimes,
        bot,
        access.full_access,
    )?;
    let runtime = base
        .with_request_access(
            access.full_access,
            &access.write_roots,
            &access.read_roots,
            working_dir,
            access.current_grants.as_deref(),
            access.current_read_grants.as_deref(),
        )
        .map_err(|error| error.to_string())?;
    // The bridge set travels with the frame, like the grants: a Bot whose
    // owner changed it runs the next action under the new set, and the
    // daemon stages only the presets the frame names.
    let runtime = runtime.with_cli_bridges(access.cli_bridges.clone());

    Ok(Arc::new(runtime))
}

/// Returns this Bot's opened runtime base, opening it on first use.
///
/// The base holds the Bot's folder descriptor and the sandbox decision for its
/// access model. A full-access base is opened without a scan or a bubblewrap
/// probe; a granted base is scanned and fenced once per connection.
#[allow(clippy::too_many_arguments)]
pub fn machine_base(
    workspace: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    isolation: &ReadIsolation,
    runtimes: &Runtimes,
    bot: &str,
    full_access: bool,
) -> Result<Arc<LocalRuntime>, String> {
    // The Bot must be one identifier component; reject anything else before
    // touching the filesystem.
    folder_for(workspace, bot)?;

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
            // Windows keeps the Bot folder as a verified directory handle and
            // uses the same machine read/write/access model as Unix.
            #[cfg(windows)]
            let runtime = {
                let root =
                    LocalRuntime::open_workspace(workspace).map_err(|error| error.to_string())?;
                if full_access {
                    LocalRuntime::full_access(&root, bot).map_err(|error| error.to_string())?
                } else {
                    LocalRuntime::machine_at(&root, bot, hidden.to_vec())
                        .map_err(|error| error.to_string())?
                        .with_denied(denied.to_vec())
                        .with_read_isolation(isolation.clone())
                }
            };
            // Open the workspace root without following a symlink, then walk
            // the Bot's folder through descriptors: a swapped path component
            // can never redirect the runtime outside its folder.
            #[cfg(not(windows))]
            let runtime = {
                let root =
                    LocalRuntime::open_workspace(workspace).map_err(|error| error.to_string())?;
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
                        .with_read_isolation(isolation.clone())
                }
            };
            Ok(Arc::clone(entry.insert(Arc::new(runtime))))
        }
    }
}

/// Returns the folder a Bot works in, refusing a name that is not an identifier.
pub fn folder_for(workspace: &Path, bot: &str) -> Result<PathBuf, String> {
    let id: Id = bot
        .parse()
        .map_err(|_| format!("the Space named a Bot {bot:?}, which is not an identifier"))?;

    Ok(workspace.join(id.to_string()))
}

/// Reads a File with the same access and working directory its run had.
///
/// A verification of a write an interrupted full-access run may have made
/// outside the Bot's folder has to reach the same paths that run could.
#[allow(clippy::too_many_arguments)]
pub async fn read_for_run(
    workspace: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    isolation: &ReadIsolation,
    runtimes: &Runtimes,
    bot: &str,
    access: &AccessFrame,
    working_dir: Option<&str>,
    worker: bool,
    path: &str,
) -> Result<Vec<u8>, String> {
    let runtime = bot_runtime(
        workspace,
        hidden,
        denied,
        isolation,
        runtimes,
        bot,
        access,
        working_dir,
        worker,
    )?;
    runtime
        .read_bytes(path)
        .await
        .map_err(|error| error.to_string())
}

/// Opens the narrowed runtime a Space-selected File delivery writes through.
///
/// A worker delivery stays inside the Computer Workspace; the Bot folder is
/// only its working directory. Full access picks the base runtime that opens no
/// sandbox, while the delivery still goes through the narrowed runtime with no
/// write roots. The channel decodes the frame's bytes after this open succeeds,
/// preserving its error order for a malformed frame that also names an unusable
/// Bot.
#[allow(clippy::too_many_arguments)]
pub fn open_delivery(
    workspace: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    isolation: &ReadIsolation,
    runtimes: &Runtimes,
    bot: &str,
    full_access: bool,
    write_roots: &[String],
    worker: bool,
) -> Result<LocalRuntime, String> {
    if worker {
        worker_base(workspace, bot).and_then(|base| {
            let folder = folder_for(workspace, bot)?;
            base.with_working_dir(&folder.to_string_lossy())
                .map_err(|error| error.to_string())
        })
    } else {
        machine_base(
            workspace,
            hidden,
            denied,
            isolation,
            runtimes,
            bot,
            full_access,
        )
        .and_then(|base| {
            // A delivery always stays inside the Bot folder, even for a
            // full-access Bot; only an explicit transfer root widens it.
            base.with_machine_access(false, write_roots, None)
                .map_err(|error| error.to_string())
        })
    }
}

/// Writes one File's decoded bytes and returns their length for the receipt.
pub async fn deliver_file(
    runtime: &LocalRuntime,
    path: &str,
    bytes: Vec<u8>,
) -> Result<usize, String> {
    let length = bytes.len();
    runtime
        .write_bytes(path, bytes)
        .await
        .map_err(|error| error.to_string())?;
    Ok(length)
}
