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

use neha::folder::is_safe_bot_folder_name;
use neha::id::Id;

use crate::LocalRuntime;
use crate::action::ComputerRuntime as _;
use crate::channel::AccessFrame;

/// What makes one cached runtime different from another: a base runtime holds
/// one Bot's folder in one Workspace and is kept across reconnects.
///
/// It holds no run directory: that is opened for each request, so a directory
/// archived and rebuilt between two runs is never served through an older
/// descriptor. The Workspace and the Bot's folder name are part of the key, so
/// changing either never reuses a runtime opened for the old directory.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RuntimeKey {
    /// The Bot whose folder the base opened.
    pub bot: String,
    /// The Computer Workspace the Bot's folder lives in.
    pub workspace: PathBuf,
    /// The Bot's locked single-component folder name, or its identifier.
    pub bot_folder: String,
}

/// The runtime bases kept for one channel, by Bot.
pub type Runtimes = Arc<Mutex<HashMap<RuntimeKey, Arc<LocalRuntime>>>>;

/// Opens the managed runtime a Hosted worker uses for one Bot.
pub fn worker_base(
    workspace: &Path,
    bot: &str,
    bot_folder: Option<&str>,
) -> Result<LocalRuntime, String> {
    let folder = folder_for(workspace, bot, bot_folder)?;
    std::fs::create_dir_all(&folder)
        .map_err(|error| format!("cannot create {}: {error}", folder.display()))?;
    LocalRuntime::worker(workspace).map_err(|error| error.to_string())
}

/// Opens a Hosted worker run in the Bot's directory.
fn worker_runtime(
    workspace: &Path,
    bot: &str,
    bot_folder: Option<&str>,
) -> Result<Arc<LocalRuntime>, String> {
    let folder = folder_for(workspace, bot, bot_folder)?;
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
    bot_folder: Option<&str>,
    access: &AccessFrame,
    working_dir: Option<&str>,
    working_dir_fallback: bool,
    ensure_shared: bool,
    worker: bool,
) -> Result<Arc<LocalRuntime>, String> {
    if worker {
        return worker_runtime(workspace, bot, bot_folder);
    }
    let runtime = machine(
        workspace,
        hidden,
        denied,
        runtimes,
        bot,
        bot_folder,
        access,
        working_dir,
        working_dir_fallback,
    )?;
    if ensure_shared {
        // The shared folder is created only after the workspace root opened
        // and validated: an unmounted volume or a symlinked root must be
        // refused without leaving a ghost `shared/` directory behind. This
        // runs even when the runtime was cached, because the root could have
        // been swapped for a symlink since the cache entry was made.
        let root = LocalRuntime::open_workspace(workspace).map_err(|error| error.to_string())?;
        drop(root);
        crate::local::workspace_is_reachable(workspace)?;
        let shared = workspace.join("shared");
        std::fs::create_dir_all(&shared)
            .map_err(|error| format!("cannot create {}: {error}", shared.display()))?;
    }
    Ok(runtime)
}

/// Returns the working folder a frame runs in and one note when a configured
/// folder is missing on a Local machine.
///
/// `fallback` marks a folder the Space filled from a Bot's or Computer's
/// configuration rather than a directory the User named for the Run. A Local
/// Computer then runs in the Bot's own folder and tells the Model, while an
/// explicit run directory that does not exist keeps failing. A Hosted worker
/// keeps its existing behavior. A missing folder, a non-directory path
/// component, or an existing non-directory falls back; a permission denial or
/// other I/O error keeps the path so opening reports the real error. The
/// runtime repeats the fallback at open time, so a folder removed after this
/// check still falls back safely.
#[cfg_attr(not(feature = "daemon"), allow(dead_code))]
pub(crate) fn working_directory_with_fallback(
    working_dir: Option<&str>,
    fallback: bool,
    worker: bool,
) -> (Option<String>, Option<String>) {
    let Some(path) = working_dir else {
        return (None, None);
    };
    if !fallback || worker {
        return (Some(path.to_owned()), None);
    }
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => (Some(path.to_owned()), None),
        Ok(_) => (None, Some(configured_folder_fallback_note(path))),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            (None, Some(configured_folder_fallback_note(path)))
        }
        // A permission or other metadata error is the action's to report:
        // opening the directory below preserves the real error instead of
        // silently running in the Bot's folder.
        Err(_) => (Some(path.to_owned()), None),
    }
}

/// Returns the note a Local action carries after falling back to the Bot's
/// folder for a configured working folder that is missing or not a folder.
#[cfg_attr(not(feature = "daemon"), allow(dead_code))]
pub(crate) fn configured_folder_fallback_note(path: &str) -> String {
    format!(
        "note: configured working folder \"{}\" was not found; using Bot workspace",
        visible_folder(path)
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
    bot_folder: Option<&str>,
    access: &AccessFrame,
    working_dir: Option<&str>,
    working_dir_fallback: bool,
) -> Result<Arc<LocalRuntime>, String> {
    let base = machine_base(workspace, hidden, denied, runtimes, bot, bot_folder)?;
    let runtime = base
        .with_request_access_fallback(
            access.full_access,
            &access.write_roots,
            &access.read_roots,
            working_dir,
            access.current_grants.as_deref(),
            access.current_read_grants.as_deref(),
            working_dir_fallback,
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
    bot_folder: Option<&str>,
) -> Result<Arc<LocalRuntime>, String> {
    // The Bot's folder must be one safe component, or the Bot must be one
    // identifier when the Space names no folder; reject anything else before
    // touching the filesystem.
    let folder_name = effective_bot_folder(bot, bot_folder)?;

    let key = RuntimeKey {
        bot: bot.to_owned(),
        workspace: workspace.to_path_buf(),
        bot_folder: folder_name.clone(),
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
            let runtime = LocalRuntime::machine_at(&root, &folder_name, hidden.to_vec())
                .map_err(|error| error.to_string())?
                .with_denied(denied.to_vec());
            Ok(Arc::clone(entry.insert(Arc::new(runtime))))
        }
    }
}

/// Returns the folder a Bot works in.
///
/// A Space that names the Bot's locked folder gets it after the same
/// single-component check every Computer uses; a Space that names none gets
/// the Bot's identifier, which must still be a valid identifier.
pub fn folder_for(
    workspace: &Path,
    bot: &str,
    bot_folder: Option<&str>,
) -> Result<PathBuf, String> {
    Ok(workspace.join(effective_bot_folder(bot, bot_folder)?))
}

/// Returns the single component a Bot's folder takes under its Workspace.
pub(crate) fn effective_bot_folder(bot: &str, bot_folder: Option<&str>) -> Result<String, String> {
    if let Some(folder) = bot_folder {
        if !is_safe_bot_folder_name(folder) {
            return Err(format!(
                "the Space named a Bot folder {folder:?}, which is not a safe folder name"
            ));
        }
        return Ok(folder.to_owned());
    }
    let id: Id = bot
        .parse()
        .map_err(|_| format!("the Space named a Bot {bot:?}, which is not an identifier"))?;

    Ok(id.to_string())
}

/// Reads a File with the same run directory its run had.
#[allow(clippy::too_many_arguments)]
pub async fn read_for_run(
    workspace: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    runtimes: &Runtimes,
    bot: &str,
    bot_folder: Option<&str>,
    access: &AccessFrame,
    working_dir: Option<&str>,
    working_dir_fallback: bool,
    worker: bool,
    path: &str,
) -> Result<Vec<u8>, String> {
    let runtime = bot_runtime(
        workspace,
        hidden,
        denied,
        runtimes,
        bot,
        bot_folder,
        access,
        working_dir,
        working_dir_fallback,
        false,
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
    bot_folder: Option<&str>,
    _full_access: bool,
    _write_roots: &[String],
    working_dir: Option<&str>,
    working_dir_fallback: bool,
    worker: bool,
) -> Result<LocalRuntime, String> {
    if worker {
        worker_base(workspace, bot, bot_folder).and_then(|base| {
            let folder = folder_for(workspace, bot, bot_folder)?;
            base.with_working_dir(&folder.to_string_lossy())
                .map_err(|error| error.to_string())
        })
    } else {
        machine_base(workspace, hidden, denied, runtimes, bot, bot_folder).and_then(|base| {
            base.with_request_access_fallback(
                false,
                &[],
                &[],
                working_dir,
                Some(&[]),
                Some(&[]),
                working_dir_fallback,
            )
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
    fn a_locked_bot_folder_is_validated_and_else_the_identifier_names_the_folder() {
        let workspace = Path::new("/home/ada/.neha/local");
        let bot = Id::new();

        assert_eq!(
            folder_for(workspace, &bot.to_string(), Some("英语备课")).unwrap(),
            workspace.join("英语备课")
        );
        assert_eq!(
            folder_for(workspace, &bot.to_string(), None).unwrap(),
            workspace.join(bot.to_string())
        );
        for folder in [
            "",
            ".",
            "..",
            "shared",
            "SHARED",
            ".hidden",
            "a/b",
            "a\\b",
            "CON",
            "trail ",
            "trail.",
            "has\u{7}control",
            &"a".repeat(129),
        ] {
            assert!(
                folder_for(workspace, &bot.to_string(), Some(folder)).is_err(),
                "{folder:?} is not a safe Bot folder"
            );
        }
        for bad_bot in ["", ".", "..", "a/b", "../escape", "not-an-identifier"] {
            assert!(
                folder_for(workspace, bad_bot, None).is_err(),
                "{bad_bot:?} is not an identifier"
            );
        }
    }

    #[test]
    fn the_runtime_cache_key_changes_with_the_workspace_and_the_bot_folder() {
        let temp = tempfile::tempdir().unwrap();
        let first_workspace = temp.path().join("one");
        let second_workspace = temp.path().join("two");
        std::fs::create_dir_all(&first_workspace).unwrap();
        std::fs::create_dir_all(&second_workspace).unwrap();
        let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
        let bot = Id::new().to_string();

        let first = machine_base(&first_workspace, &[], &[], &runtimes, &bot, None).unwrap();
        let again = machine_base(&first_workspace, &[], &[], &runtimes, &bot, None).unwrap();
        assert!(
            Arc::ptr_eq(&first, &again),
            "the same key reuses its runtime"
        );

        let locked =
            machine_base(&first_workspace, &[], &[], &runtimes, &bot, Some("Neha")).unwrap();
        assert!(
            !Arc::ptr_eq(&first, &locked),
            "a locked Bot folder has its own runtime"
        );
        let moved = machine_base(&second_workspace, &[], &[], &runtimes, &bot, None).unwrap();
        assert!(
            !Arc::ptr_eq(&first, &moved),
            "a changed Workspace has its own runtime"
        );
        let keys: Vec<RuntimeKey> = runtimes.lock().unwrap().keys().cloned().collect();
        assert_eq!(keys.len(), 3);
        assert!(keys.iter().any(|key| {
            key.bot == bot && key.workspace == first_workspace && key.bot_folder == bot
        }));
        assert!(keys.iter().any(|key| {
            key.bot == bot && key.workspace == first_workspace && key.bot_folder == "Neha"
        }));
        assert!(keys.iter().any(|key| {
            key.bot == bot && key.workspace == second_workspace && key.bot_folder == bot
        }));
    }

    #[test]
    fn only_a_multi_bot_local_run_ensures_the_shared_folder() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
        let bot = Id::new().to_string();
        let access = AccessFrame::default();

        bot_runtime(
            &workspace,
            &[],
            &[],
            &runtimes,
            &bot,
            None,
            &access,
            None,
            false,
            false,
            false,
        )
        .unwrap();
        assert!(
            !workspace.join("shared").exists(),
            "a single-Bot Local run leaves the Workspace clean"
        );

        bot_runtime(
            &workspace,
            &[],
            &[],
            &runtimes,
            &bot,
            None,
            &access,
            None,
            false,
            true,
            false,
        )
        .unwrap();
        assert!(
            workspace.join("shared").is_dir(),
            "a multi-Bot Local run creates the shared folder"
        );

        // A Hosted worker never derives shared/ from the flag: its container
        // prepares the folder when it starts.
        std::fs::remove_dir(workspace.join("shared")).unwrap();
        bot_runtime(
            &workspace,
            &[],
            &[],
            &runtimes,
            &bot,
            Some("Neha"),
            &access,
            None,
            false,
            true,
            true,
        )
        .unwrap();
        assert!(
            !workspace.join("shared").exists(),
            "the worker keeps its own shared folder"
        );
    }

    #[cfg(unix)]
    #[test]
    fn ensure_shared_refuses_a_symlink_swapped_after_the_runtime_is_cached() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
        let bot = Id::new().to_string();
        bot_runtime(
            &workspace,
            &[],
            &[],
            &runtimes,
            &bot,
            None,
            &AccessFrame::default(),
            None,
            false,
            false,
            false,
        )
        .expect("the first runtime opens the ordinary workspace");

        // Swap the cached root for a symlink to another directory.
        let real = temp.path().join("real");
        std::fs::rename(&workspace, &real).unwrap();
        std::os::unix::fs::symlink(&real, &workspace).unwrap();
        let error = bot_runtime(
            &workspace,
            &[],
            &[],
            &runtimes,
            &bot,
            None,
            &AccessFrame::default(),
            None,
            false,
            true,
            false,
        )
        .err()
        .expect("cached runtime still validates the root before shared");
        assert!(!error.is_empty(), "{error}");
        assert!(
            !real.join("shared").exists(),
            "no shared ghost directory is created through a swapped symlink"
        );
        assert!(!workspace.join("shared").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ensure_shared_refuses_an_unmounted_volume_without_a_shared_ghost() {
        let missing = PathBuf::from(format!("/mnt/neha-shared-test-{}", Id::new()));
        let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
        let bot = Id::new().to_string();
        let error = bot_runtime(
            &missing,
            &[],
            &[],
            &runtimes,
            &bot,
            None,
            &AccessFrame::default(),
            None,
            false,
            true,
            false,
        )
        .err()
        .expect("an unmounted volume is refused");
        assert!(
            error.contains("is not mounted") || error.contains("unavailable"),
            "{error}"
        );
        assert!(
            !missing.join("shared").exists(),
            "no shared ghost directory is created on an unmounted volume"
        );
        assert!(!missing.exists(), "the workspace itself is not created");
    }

    #[cfg(unix)]
    #[test]
    fn ensure_shared_refuses_a_symlinked_workspace_without_a_shared_ghost() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
        let bot = Id::new().to_string();
        let error = bot_runtime(
            &link,
            &[],
            &[],
            &runtimes,
            &bot,
            None,
            &AccessFrame::default(),
            None,
            false,
            true,
            false,
        )
        .err()
        .expect("a symlinked workspace is refused");
        assert!(!error.is_empty(), "{error}");
        assert!(
            !real.join("shared").exists(),
            "no shared ghost directory is created through a symlinked workspace"
        );
        assert!(!link.join("shared").exists());
    }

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

        // A file or a path under a file is not a folder and falls back.
        let file = temp.path().join("plain.txt");
        std::fs::write(&file, "not a folder").unwrap();
        for path in [file.clone(), file.join("child")] {
            let text = path.to_string_lossy().into_owned();
            let (directory, note) = working_directory_with_fallback(Some(&text), true, false);
            assert_eq!(directory, None, "{path:?}");
            assert!(note.is_some(), "{path:?}");
        }

        // A permission denial is not a missing folder: preserve the path so
        // opening it reports the real error.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            struct Restore(PathBuf);
            impl Drop for Restore {
                fn drop(&mut self) {
                    let _ =
                        std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
                }
            }

            let parent = temp.path().join("locked");
            let child = parent.join("project");
            std::fs::create_dir_all(&child).unwrap();
            let restore = Restore(parent.clone());
            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::metadata(&child).is_err() {
                let text = child.to_string_lossy().into_owned();
                let (directory, note) = working_directory_with_fallback(Some(&text), true, false);
                assert_eq!(directory.as_deref(), Some(text.as_str()));
                assert_eq!(note, None);
            }
            drop(restore);
        }

        // Another metadata error is preserved the same way.
        let invalid = format!("{}/bad\0path", temp.path().display());
        let (directory, note) = working_directory_with_fallback(Some(&invalid), true, false);
        assert_eq!(directory.as_deref(), Some(invalid.as_str()));
        assert_eq!(note, None);

        // A path with a control character renders on one line.
        let multiline = temp.path().join("a\nb").to_string_lossy().into_owned();
        let (_, note) = working_directory_with_fallback(Some(&multiline), true, false);
        let note = note.expect("a missing configured folder reports a note");
        assert!(!note.contains('\n'), "{note}");
        assert!(note.contains("a\\nb"), "{note}");
    }
}
