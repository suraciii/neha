//! Runtime selection and File transfers for a resident Computer.
//!
//! The daemon owns the channel, pairing, screens, and cancellation. This module
//! owns the rules that turn one Bot's access into an opened runtime: the
//! workspace folder, the cached base, the per-run directory, and the narrower
//! runtime a Space-selected File delivery uses.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use neha::id::Id;

use crate::LocalRuntime;
use crate::action::ComputerRuntime as _;
use crate::channel::AccessFrame;

/// What makes one cached runtime different from another: a base runtime holds
/// the Bot's folder and is kept across reconnects.
///
/// It holds no run directory: that is opened for each request, so a directory
/// archived and rebuilt between two runs is never served through an older
/// descriptor.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RuntimeKey {
    /// The Bot whose folder the base opened.
    pub bot: String,
}

/// The runtime bases kept for one channel, by Bot.
pub type Runtimes = Arc<Mutex<HashMap<RuntimeKey, Arc<LocalRuntime>>>>;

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
        runtimes,
        bot,
        access,
        working_dir,
    )
}

/// Returns the working folder a frame runs in and one note when a configured
/// folder is missing on a Local machine.
///
/// `fallback` marks a folder the Space filled from a Bot's or Computer's
/// configuration rather than a directory the User named for the Run. A Local
/// Computer then runs in the Bot's own folder and tells the Model, while an
/// explicit run directory that does not exist keeps failing. A Hosted worker
/// keeps its existing behavior.
#[cfg_attr(not(feature = "daemon"), allow(dead_code))]
pub(crate) fn working_directory_with_fallback(
    working_dir: Option<&str>,
    fallback: bool,
    worker: bool,
) -> (Option<String>, Option<String>) {
    let Some(path) = working_dir else {
        return (None, None);
    };
    if !fallback || worker || Path::new(path).is_dir() {
        return (Some(path.to_owned()), None);
    }
    (
        None,
        Some(format!(
            "note: configured working folder \"{}\" was not found; using Bot workspace",
            visible_folder(path)
        )),
    )
}

/// Makes a folder path printable on one line of Model-visible output.
#[cfg_attr(not(feature = "daemon"), allow(dead_code))]
fn visible_folder(path: &str) -> String {
    let mut shown = String::with_capacity(path.len());
    for ch in path.chars() {
        match ch {
            '\n' => shown.push_str("\\n"),
            '\r' => shown.push_str("\\r"),
            '\t' => shown.push_str("\\t"),
            '\u{2028}' => shown.push_str("\\u{2028}"),
            '\u{2029}' => shown.push_str("\\u{2029}"),
            ch if ch.is_control() => shown.push_str(&format!("\\u{{{:x}}}", ch as u32)),
            ch => shown.push(ch),
        }
    }
    shown
}

/// Returns this Bot's runtime with one request's run directory.
///
/// A Local Computer executes natively, so the frame's access fields change
/// nothing; they stay on the wire for a v18 daemon and the Space's approvals.
/// `working_dir` is the directory the run works in, and it is opened here for
/// this request only; the cached base holds none.
#[allow(clippy::too_many_arguments)]
fn machine(
    workspace: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    runtimes: &Runtimes,
    bot: &str,
    access: &AccessFrame,
    working_dir: Option<&str>,
) -> Result<Arc<LocalRuntime>, String> {
    let base = machine_base(workspace, hidden, denied, runtimes, bot)?;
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

    Ok(Arc::new(runtime))
}

/// Returns this Bot's opened native runtime base, opening it on first use.
///
/// The base holds the Bot's folder and the Computer's configuration roots. It
/// opens no sandbox and probes nothing, so a machine without bubblewrap serves
/// a Local Computer.
pub fn machine_base(
    workspace: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    runtimes: &Runtimes,
    bot: &str,
) -> Result<Arc<LocalRuntime>, String> {
    // The Bot must be one identifier component; reject anything else before
    // touching the filesystem.
    folder_for(workspace, bot)?;

    let key = RuntimeKey {
        bot: bot.to_owned(),
    };
    let mut runtimes = runtimes
        .lock()
        .map_err(|_| "the runtime table is locked".to_owned())?;
    match runtimes.entry(key) {
        Entry::Occupied(entry) => Ok(Arc::clone(entry.get())),
        Entry::Vacant(entry) => {
            // Open the workspace root without following a symlink, then open
            // the Bot's folder: a swapped path component can never redirect the
            // runtime outside its workspace.
            let root =
                LocalRuntime::open_workspace(workspace).map_err(|error| error.to_string())?;
            let runtime = LocalRuntime::machine_at(&root, bot, hidden.to_vec())
                .map_err(|error| error.to_string())?
                .with_denied(denied.to_vec());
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

/// Reads a File with the same run directory its run had.
#[allow(clippy::too_many_arguments)]
pub async fn read_for_run(
    workspace: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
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

/// Opens the runtime a Space-selected File delivery writes through.
///
/// A worker delivery stays inside the Computer Workspace; the Bot folder is
/// only its working directory. A Local delivery runs natively like every other
/// Local file tool, using the frame's run directory (or the Bot's folder) as
/// the base for a relative path. The channel decodes the frame's bytes after
/// this open succeeds, preserving its error order for a malformed frame that
/// also names an unusable Bot.
#[allow(clippy::too_many_arguments)]
pub fn open_delivery(
    workspace: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    runtimes: &Runtimes,
    bot: &str,
    _full_access: bool,
    _write_roots: &[String],
    working_dir: Option<&str>,
    worker: bool,
) -> Result<LocalRuntime, String> {
    if worker {
        worker_base(workspace, bot).and_then(|base| {
            let folder = folder_for(workspace, bot)?;
            base.with_working_dir(&folder.to_string_lossy())
                .map_err(|error| error.to_string())
        })
    } else {
        machine_base(workspace, hidden, denied, runtimes, bot).and_then(|base| {
            base.with_machine_access(false, &[], working_dir)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configured_missing_folder_falls_back_only_for_a_local_run() {
        let temp = tempfile::tempdir().unwrap();
        let existing = temp.path().join("project");
        std::fs::create_dir_all(&existing).unwrap();
        let missing = temp.path().join("missing");
        let missing_text = missing.to_string_lossy().into_owned();
        let existing_text = existing.to_string_lossy().into_owned();

        // A configured folder that disappeared falls back to the Bot's folder
        // with one note naming the folder the frame sent.
        let (directory, note) = working_directory_with_fallback(Some(&missing_text), true, false);
        assert_eq!(directory, None);
        let note = note.expect("a missing configured folder reports a note");
        assert!(
            note.starts_with("note: configured working folder \""),
            "{note}"
        );
        assert!(
            note.ends_with("\" was not found; using Bot workspace"),
            "{note}"
        );
        assert!(note.contains(&missing_text.replace('\n', "\\n")), "{note}");

        // An explicit run directory keeps failing through the runtime.
        let (directory, note) = working_directory_with_fallback(Some(&missing_text), false, false);
        assert_eq!(directory.as_deref(), Some(missing_text.as_str()));
        assert_eq!(note, None);

        // A Hosted worker keeps its existing behavior.
        let (directory, note) = working_directory_with_fallback(Some(&missing_text), true, true);
        assert_eq!(directory.as_deref(), Some(missing_text.as_str()));
        assert_eq!(note, None);

        // A configured folder that exists runs there with no note.
        let (directory, note) = working_directory_with_fallback(Some(&existing_text), true, false);
        assert_eq!(directory.as_deref(), Some(existing_text.as_str()));
        assert_eq!(note, None);

        // No working folder means the Bot's folder with no note.
        assert_eq!(
            working_directory_with_fallback(None, true, false),
            (None, None)
        );

        // A path with a control character renders on one line.
        let multiline = temp.path().join("a\nb").to_string_lossy().into_owned();
        let (_, note) = working_directory_with_fallback(Some(&multiline), true, false);
        let note = note.expect("a missing configured folder reports a note");
        assert!(!note.contains('\n'), "{note}");
        assert!(note.contains("a\\nb"), "{note}");
    }
}
