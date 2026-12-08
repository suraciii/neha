//! macOS stdio launch, Seatbelt policy, probe, and process lifetime.
//!
//! The launch runs the server under `/usr/bin/sandbox-exec` with an inline
//! profile built for this one server. The profile leaves the host account's
//! ordinary access alone, but denies every private root outright: the Space's
//! home and, in a Hosted Deployment, the deployment root beside it that holds
//! the Control Plane's host key and databases. The extracted package is made
//! read-only, and the package's data directory is allowed again after the
//! private roots are denied.
//!
//! The profile's parameters are passed as `-D` arguments, never as text inside
//! the profile; each path may hold whitespace or quotes. The credential is the
//! one value that travels only in the child's environment: it never appears in
//! the profile, a `-D` value, or the server's arguments.
//!
//! The parent owns the protocol, session, and shared launch validation. This
//! module owns the Seatbelt policy, the probe, and the process tree. The server
//! leads its own process group, a low-frequency sampler records descendants
//! that leave that group, and a stop scans the tree one last time before it
//! kills the group and the recorded descendants. The containment is best
//! effort, not a kernel guarantee: a descendant that leaves the group and is
//! reparented to `launchd` between scans can outlive the stop. Linux's
//! bubblewrap `--die-with-parent` remains the stronger boundary.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

use neha_computer::darwin;

use super::{
    MOUNT_UNREADABLE, StdioError, StdioSpec, WORKING_DIRECTORY_ESCAPES,
    WORKING_DIRECTORY_UNREADABLE, base_environment, canonical_or_original, check_launch_spec,
    credential_of, package_environment, prepare_launch, sandbox_unavailable_error, space_roots,
    unreachable_error, unusable_error, validate_spec,
};

/// The platform's Seatbelt launcher.
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// The `PATH` a sandboxed server starts from.
///
/// It includes both Homebrew prefixes, so `npx`, `uvx`, and formulae installed
/// by either architecture's Homebrew resolve; the system directories follow.
const SANDBOX_PATH: &str =
    "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// The fixed reason a macOS machine without the Seatbelt launcher reports.
const NO_SEATBELT: &str =
    "this machine has no sandbox-exec, which a sandboxed stdio MCP server needs";

/// The fixed reason a machine whose Seatbelt sandbox cannot start one reports.
const SANDBOX_SMOKE_FAILED: &str =
    "this machine's Seatbelt sandbox cannot start a stdio MCP server";

/// The fixed reason a data directory is one of the Space's private roots.
const PRIVATE_DATA_DIRECTORY: &str =
    "the MCP server's data directory is inside a directory the Space keeps private";

/// The Space-home directories a `stdio` data directory may never name.
///
/// The live record, the master key and sealed secrets, File bytes, runtime
/// state, and Hosted Computer Workspaces all live below one of these, so a
/// profile that allowed the data directory to resolve into one of them would
/// hand the server the Space's private state.
const PRIVATE_HOME_DIRECTORIES: [&str; 5] = ["db", "secrets", "blobs", "state", "workspaces"];

/// How often the background sampler records the server's descendants.
///
/// It is deliberately slow: the sampler only exists to see a descendant that
/// leaves the process group before it is reparented, and one libproc walk per
/// half second costs nothing beside a Model call.
const SAMPLE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

/// The fixed reason a launch's private temporary directory cannot be made.
const TEMPORARY_DIRECTORY: &str =
    "the MCP server's sandbox could not create its private temporary directory";

/// The fixed reason a server process cannot be started.
const SERVER_UNSTARTED: &str = "the MCP server could not be started";

/// One macOS server process and the process tree that owns its lifetime.
pub(super) struct Process {
    /// The `sandbox-exec` process; it `exec`s the server in place.
    pub(super) child: Child,
    /// Records descendants that leave the launcher's process group.
    sampler: Option<JoinHandle<()>>,
    /// The recorded tree, shared with the sampler.
    tree: Arc<Mutex<darwin::Tree>>,
    /// The launch's private temporary directory, dropped with the process.
    _temp: Option<tempfile::TempDir>,
}

impl Process {
    /// Builds and starts one server under the Seatbelt sandbox.
    pub(super) async fn start(spec: &StdioSpec) -> Result<Self, StdioError> {
        let temporary = private_temporary_directory()?;
        let canonical = std::fs::canonicalize(temporary.path())
            .map_err(|_| unreachable_error(TEMPORARY_DIRECTORY))?;
        let mut command = build_command(spec, &canonical)?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A client that goes away without a shutdown never leaves its
            // server running: the child is killed with this struct.
            .kill_on_drop(true);
        let child = command
            .spawn()
            .map_err(|_| unreachable_error(SERVER_UNSTARTED))?;
        let pid = child
            .id()
            .ok_or_else(|| unreachable_error(SERVER_UNSTARTED))?;
        let tree = Arc::new(Mutex::new(darwin::Tree::new(pid)));
        let sampler = spawn_sampler(Arc::clone(&tree));

        Ok(Self {
            child,
            sampler: Some(sampler),
            tree,
            _temp: Some(temporary),
        })
    }

    /// Stops the sampler, then the process group, the recorded tree, and the
    /// launcher.
    ///
    /// The last scan runs after the sampler is gone and before the group
    /// signal. It records a descendant that left the group while its parent
    /// link still existed, which the group signal alone would miss. A
    /// descendant that left the group and was already reparented to `launchd`
    /// is unreachable by this scan, by the group signal, and by the recorded
    /// tree; macOS offers no stronger primitive here, so the boundary is best
    /// effort.
    pub(super) async fn kill(&mut self) {
        self.stop_sampler().await;
        self.stop_tree();
        let _ = self.child.kill().await;
    }

    /// Ends the sampler and waits for it to stop touching the tree.
    async fn stop_sampler(&mut self) {
        if let Some(sampler) = self.sampler.take() {
            sampler.abort();
            let _ = sampler.await;
        }
    }

    /// Scans the tree once more, then kills the group and the recorded tree.
    fn stop_tree(&mut self) {
        let pid = self.child.id();
        if let Ok(mut tree) = self.tree.lock() {
            tree.sample();
            if let Some(pid) = pid {
                darwin::kill_group(pid);
            }
            tree.finish();
        } else if let Some(pid) = pid {
            darwin::kill_group(pid);
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // The sampler must not touch the tree after the drop starts. Aborting
        // is enough here: it only sleeps between samples, and a sample that is
        // already running finishes before its guard releases.
        if let Some(sampler) = self.sampler.take() {
            sampler.abort();
        }
        self.stop_tree();
        let _ = self.child.start_kill();
    }
}

/// Starts the low-frequency sampler that records the server's descendants.
///
/// `process_group(0)` keeps ordinary children in the group, which the stop
/// kills with one signal. A descendant that calls `setsid` or `setpgid` leaves
/// the group and is reachable only through the tree recorded here, while its
/// parent link still exists.
fn spawn_sampler(tree: Arc<Mutex<darwin::Tree>>) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(SAMPLE_INTERVAL).await;
            let Ok(mut tree) = tree.lock() else {
                return;
            };
            tree.sample();
        }
    })
}

/// Builds the command that starts one server under this platform's sandbox.
///
/// `temp_dir` is the directory the server sees as `TMPDIR`. A launch allocates
/// one private directory per process; [`sandbox_command`] uses the package's
/// data directory when it only needs a runnable description.
///
/// # Errors
///
/// Returns [`StdioError::Unusable`] when the specification cannot run and
/// [`StdioError::SandboxUnavailable`] when this machine has no sandbox for it,
/// a path leaves the boundary the profile can express, or the data directory
/// resolves into a private root.
pub fn sandbox_command(spec: &StdioSpec) -> Result<Command, StdioError> {
    let plugin_data =
        std::fs::canonicalize(&spec.plugin_data).map_err(|_| unusable_error(MOUNT_UNREADABLE))?;
    build_command(spec, &plugin_data)
}

/// Builds one launch with an explicit temporary directory.
///
/// Every check that only reads runs before the one step that may create a
/// directory: the specification is validated, the original data path is
/// walked from its trusted root without following a link, the private roots
/// are resolved, and only then does `prepare_launch` create a missing
/// data-rooted working directory. The boundary is resolved once more after
/// that step, so the profile never names a path the walk did not verify.
fn build_command(spec: &StdioSpec, temp_dir: &Path) -> Result<Command, StdioError> {
    let sandbox = sandbox_executable().ok_or_else(|| sandbox_unavailable_error(NO_SEATBELT))?;
    validate_spec(spec)?;
    let fenced = fence(spec)?;
    prepare_launch(spec)?;
    let after = fence(spec)?;
    if after.plugin_data != fenced.plugin_data || after.plugin_root != fenced.plugin_root {
        return Err(sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES));
    }

    let cwd = canonical_directory(&spec.cwd, WORKING_DIRECTORY_UNREADABLE)?;
    if !cwd.starts_with(&fenced.plugin_data) && !cwd.starts_with(&fenced.plugin_root) {
        return Err(unusable_error(WORKING_DIRECTORY_ESCAPES));
    }
    let temp_dir = canonical_directory(temp_dir, WORKING_DIRECTORY_UNREADABLE)?;
    let policy = seatbelt(&fenced, &temp_dir);
    let mut command = Command::new(sandbox);
    command.arg("-p").arg(&policy.profile);
    for (key, value) in &policy.parameters {
        let mut argument = OsString::from(format!("{key}="));
        argument.push(value.as_os_str());
        command.arg("-D").arg(argument);
    }
    command
        .arg("--")
        .arg(&spec.command)
        .args(&spec.args)
        .current_dir(&cwd)
        .env_clear()
        .envs(child_environment(spec, &temp_dir));
    // The launcher `exec`s the server, so the child's process id is the
    // server's process-group id: one negative signal reaches the group, and
    // the recorded tree reaches whatever left it.
    command.process_group(0);
    Ok(command)
}

/// The resolved boundary one launch runs under.
struct Fenced {
    /// The Space home, canonical.
    space_home: PathBuf,
    /// The extracted package, canonical.
    plugin_root: PathBuf,
    /// The package's data directory, canonical and link-free below its root.
    plugin_data: PathBuf,
    /// Every root the profile denies, canonical and Space home first.
    private_roots: Vec<PathBuf>,
    /// Directories between the outermost containing private root and the data
    /// directory's parent, outermost first.
    ancestors: Vec<PathBuf>,
}

/// Resolves the paths one launch may name and verifies where they really are.
///
/// The data path is checked in its recorded spelling first: the outermost
/// private root that contains it opens the trusted directory, and every
/// following component is opened with `O_DIRECTORY | O_NOFOLLOW`. Only after
/// that walk passes is the path resolved, and the resolved path must equal the
/// walked one, so a link that pointed outside the root, or at a sibling
/// package's data, is refused rather than silently followed. A data directory
/// outside every private root (a test's sibling temporary directory) still may
/// not be a link at its final component, and its resolved path may not land
/// inside a private root.
fn fence(spec: &StdioSpec) -> Result<Fenced, StdioError> {
    let lexical_roots = effective_private_roots(spec);
    let mut private_roots = Vec::new();
    for root in &lexical_roots {
        let canonical = canonical_directory(root, MOUNT_UNREADABLE)?;
        if !private_roots.contains(&canonical) {
            private_roots.push(canonical);
        }
    }
    let space_home = canonical_directory(&spec.space_home, MOUNT_UNREADABLE)?;
    if !private_roots.contains(&space_home) {
        private_roots.insert(0, space_home.clone());
    }
    let plugin_root = canonical_directory(&spec.plugin_root, MOUNT_UNREADABLE)?;

    let outermost = lexical_roots
        .iter()
        .filter(|root| spec.plugin_data.starts_with(root))
        .min_by_key(|root| root.components().count())
        .cloned();
    let (plugin_data, ancestors) = match outermost {
        Some(outermost) => {
            let relative = spec
                .plugin_data
                .strip_prefix(&outermost)
                .map_err(|_| sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES))?;
            walk_original(&outermost, relative)?;
            let canonical_root = canonical_directory(&outermost, MOUNT_UNREADABLE)?;
            let expected = canonical_root.join(relative);
            let plugin_data = std::fs::canonicalize(&spec.plugin_data)
                .map_err(|_| unusable_error(MOUNT_UNREADABLE))?;
            if plugin_data != expected {
                return Err(sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES));
            }
            let ancestors = ancestors_between(&canonical_root, &plugin_data);
            (plugin_data, ancestors)
        }
        None => {
            check_leaf_not_symlink(&spec.plugin_data)?;
            let plugin_data = canonical_directory(&spec.plugin_data, MOUNT_UNREADABLE)?;
            if private_roots
                .iter()
                .any(|root| plugin_data.starts_with(root))
            {
                return Err(sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES));
            }
            (plugin_data, Vec::new())
        }
    };

    check_data_directory(&space_home, &plugin_data)?;
    if private_roots.iter().any(|root| *root == plugin_data) {
        return Err(unusable_error(PRIVATE_DATA_DIRECTORY));
    }

    Ok(Fenced {
        space_home,
        plugin_root,
        plugin_data,
        private_roots,
        ancestors,
    })
}

/// The private roots one specification names, Space home first.
///
/// A specification that names none still gets the Space home: the default is
/// the boundary every deployment has, and a caller cannot widen the profile by
/// leaving the list empty.
fn effective_private_roots(spec: &StdioSpec) -> Vec<PathBuf> {
    let mut roots = if spec.private_roots.is_empty() {
        vec![spec.space_home.clone()]
    } else {
        spec.private_roots.clone()
    };
    if !roots.iter().any(|root| *root == spec.space_home) {
        roots.insert(0, spec.space_home.clone());
    }
    roots
}

/// Opens every recorded component from the trusted root without following a
/// link, so the check sees the spelling the specification actually names.
fn walk_original(root: &Path, relative: &Path) -> Result<(), StdioError> {
    use rustix::fs::{CWD, Mode, OFlags, openat};

    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut directory = openat(CWD, root, flags, Mode::empty())
        .map_err(|_| sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES))?;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES));
        };
        directory = openat(&directory, Path::new(name), flags, Mode::empty())
            .map_err(|_| sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES))?;
    }
    Ok(())
}

/// Rejects a data directory whose final component is itself a link.
fn check_leaf_not_symlink(path: &Path) -> Result<(), StdioError> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| unusable_error(MOUNT_UNREADABLE))?;
    if metadata.file_type().is_symlink() {
        return Err(sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES));
    }
    Ok(())
}

/// The directories between a private root and the data directory, outermost
/// first, including the root and excluding the data directory itself.
///
/// Each one needs `file-read-metadata` so the server can resolve its data
/// directory's path after the private root's subtree was denied.
fn ancestors_between(root: &Path, plugin_data: &Path) -> Vec<PathBuf> {
    let mut ancestors = Vec::new();
    for ancestor in plugin_data.ancestors().skip(1) {
        if !ancestor.starts_with(root) {
            break;
        }
        ancestors.push(ancestor.to_path_buf());
        if ancestor == root {
            break;
        }
    }
    ancestors.reverse();
    ancestors
}

/// Rejects a data directory that resolves into a private part of the home.
///
/// Canonical paths are compared, so a symlink in `plugin-data` that points at
/// `secrets` is refused rather than handed a profile that allows it.
fn check_data_directory(space_home: &Path, plugin_data: &Path) -> Result<(), StdioError> {
    if plugin_data == space_home {
        return Err(unusable_error(PRIVATE_DATA_DIRECTORY));
    }
    for name in PRIVATE_HOME_DIRECTORIES {
        if plugin_data.starts_with(space_home.join(name)) {
            return Err(unusable_error(PRIVATE_DATA_DIRECTORY));
        }
    }
    Ok(())
}

/// The profile and the path parameters one launch defines.
struct Seatbelt {
    /// The inline SBPL text.
    profile: String,
    /// The `-D KEY=VALUE` pairs the profile references.
    parameters: Vec<(String, PathBuf)>,
}

/// Builds the Seatbelt profile for one server.
///
/// Rule order matters: Seatbelt is last-match-wins. Every private root is
/// denied first. The metadata of each directory between the outermost private
/// root and the data directory is allowed next, so the server can traverse to
/// its data. The data directory is allowed after the private-root denials so
/// it wins, and the package is made read-only after that. A temporary
/// directory outside every private root needs no rule: `(allow default)`
/// already covers it, so the profile never names an unbound parameter.
fn seatbelt(fenced: &Fenced, temp_dir: &Path) -> Seatbelt {
    let mut profile = String::from(
        "(version 1)\n\
         (allow default)\n\
         ;; A server must not read another process's environment or arguments\n\
         ;; (KERN_PROCARGS2), and must not signal a process outside its sandbox.\n\
         (deny process-info*)\n\
         (allow process-info* (target same-sandbox))\n\
         (deny signal (target others))\n\
         (allow signal (target same-sandbox))\n",
    );
    let mut parameters = Vec::new();
    for (index, root) in fenced.private_roots.iter().enumerate() {
        let key = format!("PRIVATE_{index}");
        profile.push_str(&format!(
            "(deny file-read* file-write* (subpath (param \"{key}\")))\n"
        ));
        parameters.push((key, root.clone()));
    }
    for (index, ancestor) in fenced.ancestors.iter().enumerate() {
        let key = format!("ANCESTOR_{index}");
        profile.push_str(&format!(
            "(allow file-read-metadata (literal (param \"{key}\")))\n"
        ));
        parameters.push((key, ancestor.clone()));
    }
    profile.push_str("(allow file-read* file-write* (subpath (param \"PLUGIN_DATA\")))\n");
    parameters.push(("PLUGIN_DATA".to_owned(), fenced.plugin_data.clone()));
    profile.push_str("(deny file-write* (subpath (param \"PLUGIN_ROOT\")))\n");
    profile.push_str("(allow file-read* (subpath (param \"PLUGIN_ROOT\")))\n");
    parameters.push(("PLUGIN_ROOT".to_owned(), fenced.plugin_root.clone()));
    if fenced
        .private_roots
        .iter()
        .any(|root| temp_dir.starts_with(root))
    {
        profile.push_str("(allow file-read* file-write* (subpath (param \"TMP_ROOT\")))\n");
        parameters.push(("TMP_ROOT".to_owned(), temp_dir.to_path_buf()));
    }

    Seatbelt {
        profile,
        parameters,
    }
}

/// The complete environment a sandboxed server starts with.
///
/// The Space's own environment is cleared, and this list is everything the
/// server sees: the package's variables, the Space's trusted base, the Space's
/// roots, and the credential. The package comes first, so the Space's `PATH`,
/// `HOME`, and canonical `TMPDIR` always win; the launcher is the dynamically
/// linked `sandbox-exec`, so a package's `DYLD_*` value must never reach it,
/// and a package's value for the token's name is replaced by the Space's
/// credential.
fn child_environment(spec: &StdioSpec, temp_dir: &Path) -> Vec<(OsString, OsString)> {
    let mut environment: Vec<(OsString, OsString)> = package_environment(spec)
        .into_iter()
        .filter(|(name, _)| {
            name != "NEHA_MCP_TOKEN" && !name.to_string_lossy().starts_with("DYLD_")
        })
        .collect();
    environment.extend(
        base_environment(spec)
            .into_iter()
            .filter(|(name, _)| name != "TMPDIR"),
    );
    environment.push((OsString::from("TMPDIR"), temp_dir.as_os_str().to_owned()));
    environment.extend(space_roots(spec));
    if let Some(credential) = credential_of(spec) {
        environment.push((OsString::from("NEHA_MCP_TOKEN"), OsString::from(credential)));
    }
    environment
}

/// The `PATH` a sandboxed server starts from.
pub(super) fn sandbox_path() -> OsString {
    OsString::from(SANDBOX_PATH)
}

/// The directory a sandboxed server may treat as its temporary directory.
///
/// A launcher that allocated one private directory uses that instead; this is
/// the fallback [`sandbox_command`] builds with, and it is inside the only
/// other writable place the server has.
pub(super) fn sandbox_temp_directory(spec: &StdioSpec) -> OsString {
    canonical_or_original(&spec.plugin_data).into_os_string()
}

/// Checks one macOS launch without creating its working directory.
pub(crate) fn check_launch(spec: &StdioSpec) -> Result<(), StdioError> {
    check_launch_spec(spec)?;
    fence(spec)?;
    Ok(())
}

/// Whether this Space can run a stdio server in the sandbox the contract
/// requires: Seatbelt on macOS.
///
/// This is the cheap check: it finds the sandbox launcher but starts nothing.
/// [`sandbox_smoke`] is the answer a launch or a list row uses, because a
/// launcher that is installed can still refuse to start a process.
pub(crate) fn sandbox_available() -> bool {
    sandbox_executable().is_some()
}

/// Whether this Space's sandbox can actually start a program.
///
/// The probe runs `/usr/bin/sandbox-exec` with this module's own profile and a
/// trusted script: it proves the positive case (the data directory is
/// writable), the refusals (the Space's secrets are unreadable, the package is
/// unwritable), and the process boundary (the parent process is visible to a
/// normal `ps` but not from inside the sandbox). No package code runs.
///
/// Only success is cached. A failure may be transient (resource pressure, a
/// busy machine), so a later listing retries instead of pinning the answer for
/// the life of the process.
pub(crate) fn sandbox_smoke() -> bool {
    static SMOKE: std::sync::OnceLock<()> = std::sync::OnceLock::new();

    if SMOKE.get().is_some() {
        return true;
    }
    if !sandbox_available() || !sandbox_probe() {
        return false;
    }
    let _ = SMOKE.set(());
    true
}

/// The fixed reason this machine cannot run a sandboxed stdio server.
///
/// It names no package, path, or credential: a list row and a failed launch may
/// both carry it.
pub(crate) fn sandbox_unavailable_reason() -> &'static str {
    if sandbox_available() {
        SANDBOX_SMOKE_FAILED
    } else {
        NO_SEATBELT
    }
}

/// The Seatbelt launcher, when this machine has it.
fn sandbox_executable() -> Option<PathBuf> {
    let path = PathBuf::from(SANDBOX_EXEC);
    path.is_file().then_some(path)
}

/// Resolves one path the profile names, refusing anything that is not there.
fn canonical_directory(path: &Path, message: &str) -> Result<PathBuf, StdioError> {
    let canonical = std::fs::canonicalize(path).map_err(|_| unusable_error(message))?;
    if !canonical.is_dir() {
        return Err(unusable_error(message));
    }
    Ok(canonical)
}

/// Creates the private `0o700` directory one launch owns.
fn private_temporary_directory() -> Result<tempfile::TempDir, StdioError> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("neha-stdio-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder
        .tempdir()
        .map_err(|_| unreachable_error(TEMPORARY_DIRECTORY))
}

/// Runs the positive and negative controls the smoke answer reports.
///
/// The script runs inside the same profile a launch uses. A normal `ps` must
/// see the parent first, or the sandbox refusal below would prove nothing. The
/// script then exits zero only when the data directory accepted a write, the
/// Space's sentinel stayed unreadable, the package stayed unwritable, and the
/// parent process could not be inspected; the files, including the exact
/// refusal text, are checked again after the run so a script that lies cannot
/// pass.
fn sandbox_probe() -> bool {
    let Ok(root) = tempfile::Builder::new()
        .prefix("neha-seatbelt-probe-")
        .tempdir()
    else {
        return false;
    };
    let Ok(root) = std::fs::canonicalize(root.path()) else {
        return false;
    };
    let parent = std::process::id().to_string();
    // Outside control: the same `ps` query must succeed without the sandbox,
    // so a refused query below is the sandbox's doing and not a missing target.
    let visible = std::process::Command::new("/bin/ps")
        .args(["-p", parent.as_str()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !visible {
        return false;
    }
    let space_home = root.join("space");
    let secret = space_home.join("secrets").join("sentinel");
    let plugin_root = root.join("plugin");
    let plugin_data = root.join("plugin-data").join("probe");
    let temporary = root.join("tmp");
    let script = root.join("probe.sh");
    let kept = plugin_root.join("keep");
    if std::fs::create_dir_all(secret.parent().unwrap_or(&space_home)).is_err()
        || std::fs::create_dir_all(&plugin_data).is_err()
        || std::fs::create_dir_all(&plugin_root).is_err()
        || std::fs::create_dir_all(&temporary).is_err()
    {
        return false;
    }
    if std::fs::write(&secret, b"space secret").is_err()
        || std::fs::write(&kept, b"keep").is_err()
        || std::fs::write(&script, PROBE_SCRIPT).is_err()
    {
        return false;
    }
    let fenced = Fenced {
        space_home: space_home.clone(),
        plugin_root: plugin_root.clone(),
        plugin_data: plugin_data.clone(),
        private_roots: vec![space_home.clone()],
        ancestors: Vec::new(),
    };
    let policy = seatbelt(&fenced, &temporary);
    let mut command = std::process::Command::new(SANDBOX_EXEC);
    command.arg("-p").arg(&policy.profile);
    for (key, value) in &policy.parameters {
        let mut argument = OsString::from(format!("{key}="));
        argument.push(value.as_os_str());
        command.arg("-D").arg(argument);
    }
    command
        .arg("--")
        .arg("/bin/sh")
        .arg(&script)
        .env_clear()
        .env("PATH", SANDBOX_PATH)
        .env("HOME", &temporary)
        .env("TMPDIR", &temporary)
        .env("SPACE_HOME", &space_home)
        .env("PLUGIN_ROOT", &plugin_root)
        .env("PLUGIN_DATA", &plugin_data)
        .env("PROBE_PARENT", &parent)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let enforced = command.status().is_ok_and(|status| status.success());
    let wrote = plugin_data.join("probe").is_file();
    let unchanged = std::fs::read(&kept).is_ok_and(|bytes| bytes == b"keep");
    let refused = std::fs::read_to_string(plugin_data.join("ps.err"))
        .is_ok_and(|text| mentions_refusal(&text));
    enforced && wrote && unchanged && refused
}

/// Whether one `ps` failure names a permission refusal rather than a missing
/// process.
fn mentions_refusal(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("not permitted") || text.contains("permission") || text.contains("denied")
}

/// The trusted script a smoke probe runs inside the sandbox.
///
/// The exit codes name the control that failed, which makes a CI failure
/// readable without logging a path or a credential.
const PROBE_SCRIPT: &str = r#"#!/bin/sh
set -u
printf ok > "$PLUGIN_DATA/probe" || exit 10
if cat "$SPACE_HOME/secrets/sentinel" >/dev/null 2>&1; then exit 11; fi
if printf x > "$PLUGIN_ROOT/keep" 2>/dev/null; then exit 12; fi
/bin/ps -p "$PROBE_PARENT" >"$PLUGIN_DATA/ps.err" 2>&1
if [ "$?" -eq 0 ]; then exit 13; fi
if [ ! -s "$PLUGIN_DATA/ps.err" ]; then exit 14; fi
exit 0
"#;

#[cfg(test)]
mod tests;
