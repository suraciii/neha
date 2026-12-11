//! Windows write fence for the managed Local Computer runtime.
//!
//! The fence is a restricted token with a restricting SID list, not the
//! legacy `WRITE_RESTRICTED` flag: an ordinary restricted token performs the
//! restricting check on reads as well, which is what keeps the machine user's
//! profile unreadable. The list names the logon SID, `Everyone`,
//! `BUILTIN\Users` (system directories grant it), `RESTRICTED`, Authenticated
//! Users, and one deterministic capability SID per writable root, per
//! toolchain read root, and per standing read-only grant. Each writable root
//! receives the capability ACE, an ambient-delete deny, and a Low no-write-up
//! label in one security-descriptor write. The token is lowered to Low and its
//! default DACL names the workspace capability SID so anonymous pipes and
//! other objects it creates pass the second access check.
//!
//! Process creation stays in the daemon. `CreateProcessAsUserW` starts the
//! child suspended with anonymous pipes; the caller assigns the shared Job and
//! publishes cancellation before this module resumes it. Every failure kills
//! the suspended child and returns, never falling back to a bare process.

#[cfg(feature = "test-support")]
use std::cell::Cell;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::os::windows::process::ExitStatusExt as _;
use std::path::{Component, Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{LazyLock, Mutex};

use base64::Engine as _;
use sha2::{Digest, Sha256};
use tokio::process::Command;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL, LocalFree,
    SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSidToSidW, DENY_ACCESS, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetSecurityInfo,
    NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SetEntriesInAclW, SetSecurityInfo, TRUSTEE_IS_SID,
    TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    ACL, ACL_REVISION, AddMandatoryAce, CONTAINER_INHERIT_ACE, CopySid, CreateRestrictedToken,
    CreateWellKnownSid, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE, EqualSid, GetLengthSid,
    GetTokenInformation, InitializeAcl, LABEL_SECURITY_INFORMATION, SECURITY_MAX_SID_SIZE,
    SID_AND_ATTRIBUTES, SUB_CONTAINERS_AND_OBJECTS_INHERIT, SetTokenInformation,
    TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_GROUPS,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenDefaultDacl, TokenGroups, TokenIntegrityLevel,
    WinAuthenticatedUserSid, WinBuiltinUsersSid, WinLowLabelSid, WinMediumLabelSid,
    WinRestrictedCodeSid, WinWorldSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ALL_ACCESS, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_TAG_INFO, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FileAttributeTagInfo,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
    READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::SystemServices::{
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, SE_GROUP_INTEGRITY, SE_GROUP_LOGON_ID,
    SYSTEM_MANDATORY_LABEL_ACE_TYPE, SYSTEM_MANDATORY_LABEL_NO_READ_UP,
    SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    OpenProcessToken, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, ResumeThread,
    STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

use super::process::RunningShell;
use crate::win32::{JobObject, Win32Error, last_error_code};

mod grants;
pub(super) use grants::{
    ExtraRoot, grant_read_file, grant_read_root, reconcile_grants, reconcile_read_grants,
};

/// `GENERIC_WRITE | DELETE | FILE_DELETE_CHILD`, without `WRITE_DAC` or
/// `WRITE_OWNER`. The confined child cannot rewrite the capability ACL.
const WRITE_GRANT: u32 = 0x0011_0156;
/// Read and write on a folder the Bot may write. The read half matters because
/// the token is restricted for reads too: a folder the Bot may write but not
/// read would be useless.
const READ_WRITE_GRANT: u32 = WRITE_GRANT | FILE_GENERIC_READ;
/// Read and traverse on a folder the Bot may only read.
const READ_GRANT: u32 = FILE_GENERIC_READ;
const SW_HIDE: u16 = 0;
const HIDDEN_LABEL_POLICY: u32 =
    SYSTEM_MANDATORY_LABEL_NO_READ_UP | SYSTEM_MANDATORY_LABEL_NO_WRITE_UP;
const MAX_HIDDEN_TREE_ENTRIES: usize = 10_000;
const MAX_HIDDEN_TREE_DEPTH: usize = 32;
/// One serialized ACL read-merge-write sequence inside this daemon.
static ACL_LOCK: Mutex<()> = Mutex::new(());

/// The recursive toolchain walk this process already did, per root and per
/// Workspace capability SID, with the root metadata it saw.
///
/// Each Bot folder has its own capability SID, so the read ACE the first Bot
/// writes does not let a second Bot's shell read the same toolchain. Every
/// shell therefore ensures the root ACE for its own SID, and only the
/// recursive walk is cached. A root replaced at the same path gets a new
/// stamp and is walked again.
static FENCED_TOOLCHAINS: LazyLock<Mutex<HashMap<PathBuf, HashMap<String, RootStamp>>>> =
    LazyLock::new(Default::default);

/// The root metadata that tells a replaced toolchain root from the old one.
#[derive(Clone, Copy, PartialEq, Eq)]
struct RootStamp {
    created: Option<std::time::SystemTime>,
    modified: Option<std::time::SystemTime>,
}

fn root_stamp(path: &Path) -> Option<RootStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(RootStamp {
        created: metadata.created().ok(),
        modified: metadata.modified().ok(),
    })
}
#[cfg(feature = "test-support")]
thread_local! {
    static FORCE_TOKEN_FAILURE: Cell<bool> = const { Cell::new(false) };
}

/// Derives the deterministic capability SID for one canonical directory.
pub fn workspace_write_sid(path: &Path) -> String {
    sid_from_digest(&Sha256::digest(path.to_string_lossy().as_bytes()), None)
}

/// Derives the private temporary directory's distinct capability SID.
pub fn temp_write_sid(path: &Path) -> String {
    let mut digest = Sha256::new();
    digest.update(b"temp\0");
    digest.update(path.to_string_lossy().as_bytes());
    sid_from_digest(&digest.finalize(), Some(1))
}

/// Derives the capability SID of one standing read-only grant.
///
/// A read grant is a gesture the owner can revoke, so it gets its own
/// capability SID instead of the Workspace's. Only the grants still present in
/// the action's current list enter the token's restricting list: a token built
/// after a restart or an offline revocation simply does not carry the revoked
/// grant's SID, whatever ACE an earlier run left on the directory.
pub fn read_grant_sid(bot: &Path, folder: &Path) -> String {
    let mut digest = Sha256::new();
    digest.update(b"read\0");
    digest.update(bot.file_name().unwrap_or_default().as_encoded_bytes());
    digest.update(b"\0");
    digest.update(folder.to_string_lossy().to_ascii_lowercase().as_bytes());
    sid_from_digest(&digest.finalize(), Some(4))
}

fn sid_from_digest(digest: &[u8], third: Option<u32>) -> String {
    let first =
        u32::from_le_bytes(digest[0..4].try_into().expect("SHA-256 length")) % 0x3fff_ffff + 1;
    let second =
        u32::from_le_bytes(digest[4..8].try_into().expect("SHA-256 length")) % 0x3fff_ffff + 1;
    match third {
        Some(third) => format!("S-1-4-{first}-{second}-{third}"),
        None => format!("S-1-4-{first}-{second}"),
    }
}

/// The read-hiding result and non-fatal diagnostics from one fence probe.
#[derive(Debug)]
pub struct ProbeReport {
    /// Whether every hidden directory rejected the Low-integrity reader.
    pub read_hidden: bool,
    /// Read-label or probe failures that do not disable the write fence.
    pub warnings: Vec<String>,
}

/// One initialized fence: standing directory edits plus its restricted token.
pub struct WindowsSandbox {
    token: RestrictedToken,
    warnings: Vec<String>,
    root: PathBuf,
    read_hiding_complete: bool,
    temporary_access: Vec<grants::CommandAccess>,
}

impl Drop for WindowsSandbox {
    fn drop(&mut self) {
        let _guard = ACL_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        while let Some(access) = self.temporary_access.pop() {
            if let Err(error) = access.restore() {
                tracing::warn!(target: "neha::computer", event = "computer.fence.cwd_restore", %error);
            }
        }
    }
}

impl WindowsSandbox {
    /// Applies the write roots, the machine's toolchain reads, and the hidden
    /// labels, then creates the token.
    ///
    /// Write-root failures roll back every descriptor this call changed, in
    /// reverse order. Hidden-label failures are reported without disabling the
    /// write fence; the caller probes and documents the effective read boundary.
    pub fn new(
        root: &Path,
        temporary: &Path,
        extra: Vec<ExtraRoot>,
        hidden: &[PathBuf],
        read_grants: &[PathBuf],
    ) -> Result<Self, Win32Error> {
        // The pure toolchain directories a developer's shells run from are
        // inside the user profile, which the read-restricted token cannot read
        // without an explicit capability. They are read-only and exclude every
        // credential store; the same list bounds the file tools. A toolchain
        // that cannot be opened is a warning, not a reason to refuse a shell.
        let mut toolchain = super::read_isolation::machine_home()
            .map(|home| super::read_isolation::toolchain_read_roots(&home))
            .unwrap_or_default();
        // The daemon's own directory holds the `neha` binary the Bot's shell
        // runs. A per-user install lives inside the profile, which the
        // restricted token cannot read without a capability.
        if let Some(directory) = super::default_cli_dir()
            && directory.is_dir()
        {
            toolchain.push(directory);
        }
        Self::new_with(root, temporary, extra, hidden, &toolchain, read_grants)
    }

    /// Applies one fence with an explicit toolchain read list.
    ///
    /// The fence probe passes none, so probing never writes an access-control
    /// entry into the machine user's real toolchain directories.
    fn new_with(
        root: &Path,
        temporary: &Path,
        extra: Vec<ExtraRoot>,
        hidden: &[PathBuf],
        toolchain: &[PathBuf],
        read_grants: &[PathBuf],
    ) -> Result<Self, Win32Error> {
        let _guard = ACL_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let expected_root_parent = root.parent().ok_or_else(|| {
            Win32Error::new("verify_path", 0, "the workspace has no parent directory")
        })?;
        let root = OpenedPath::open(root)?;
        let root_parent = verified_directory_path(expected_root_parent)?;
        if root.path.parent() != Some(root_parent.as_path()) {
            return Err(Win32Error::new(
                "verify_path",
                0,
                "the workspace resolved outside its expected parent",
            ));
        }
        let temporary_parent = verified_directory_path(&std::env::temp_dir())?;
        let temporary = OpenedPath::open(temporary)?;
        if !temporary
            .file
            .metadata()
            .map_err(|error| Win32Error::new("GetFileInformationByHandle", 0, error.to_string()))?
            .is_dir()
        {
            return Err(Win32Error::new(
                "verify_path",
                0,
                "the temporary root is not a directory",
            ));
        }
        if temporary.path.parent() != Some(temporary_parent.as_path()) {
            return Err(Win32Error::new(
                "verify_path",
                0,
                "the temporary directory resolved outside the system temporary directory",
            ));
        }
        if temporary.path.starts_with(&root.path) {
            return Err(Win32Error::new(
                "verify_path",
                0,
                "the temporary directory must be outside the workspace",
            ));
        }
        scan_write_root(&root)?;
        let root_sid = parse_sid(&workspace_write_sid(&root.path))?;
        let temporary_sid = parse_sid(&temp_write_sid(&temporary.path))?;
        let low = well_known_sid(WinLowLabelSid)?;
        let world = well_known_sid(WinWorldSid)?;
        // The system directories are readable through BUILTIN\Users, which
        // the token carries as a restricting SID as well: an ordinary Windows
        // program must be able to read its own runtime and Program Files. The
        // user profile grants it nothing, so the machine user's home stays
        // unreadable even though the daemon user is a member.
        let users = well_known_sid(WinBuiltinUsersSid)?;
        // The restricting check applies to reads as well. The restricted
        // token's own SID list must still reach the registry a normal program
        // reads: `RESTRICTED` is the SID the default HKCU and HKLM ACLs grant
        // for restricted tokens, and Authenticated Users is what policy keys
        // grant. Neither is granted read on the user profile.
        let authenticated = well_known_sid(WinAuthenticatedUserSid)?;
        let restricted_code = well_known_sid(WinRestrictedCodeSid)?;
        // A read-only grant the owner still holds is a capability of its own:
        // its SID enters this token only while the action's current grant list
        // names the folder. That is what makes a restart or an offline
        // revocation effective even if an ACE from an earlier run survives.
        let read_grant_sids = read_grants
            .iter()
            .map(|folder| parse_sid(&read_grant_sid(&root.path, folder)))
            .collect::<Result<Vec<_>, _>>()?;
        let ambient = if extra.is_empty() {
            None
        } else {
            Some(grants::Ambient::new()?)
        };
        let extras = match &ambient {
            Some(ambient) => grants::select_roots(extra, &root.path, &temporary.path, ambient)?,
            None => vec![],
        };
        let mut rollback = Vec::new();
        let mut warnings = Vec::new();
        let mut read_hiding_complete = true;

        for (path, sid) in [(&root, &root_sid), (&temporary, &temporary_sid)] {
            match apply_write_root(path, sid, &low, &world) {
                Ok(Some(snapshot)) => rollback.push(snapshot),
                Ok(None) => {}
                Err(error) => {
                    restore_all(&mut rollback);
                    return Err(error);
                }
            }
        }
        // An inheritable ACE reaches only objects created after it is
        // written. The Bot folder and every grant can already hold files from
        // an earlier run or from the owner, and the read-restricted token must
        // read and change those too, so each existing entry gets the same
        // capability grant and Low label within the scan's budget.
        if let Err(error) = fence_existing_children(&root, &root_sid, &low, &world, &mut rollback) {
            restore_all(&mut rollback);
            return Err(error);
        }
        let mut command_edits: Vec<grants::CommandAccess> = Vec::new();
        for extra in &extras {
            // A one-off root's existing entries are command-scoped too: their
            // snapshots join the root's in one restore guard.
            let start = rollback.len();
            if let Err(error) =
                fence_existing_children(&extra.opened, &extra.sid, &low, &world, &mut rollback)
            {
                restore_all(&mut rollback);
                return Err(error);
            }
            let applied =
                apply_write_root_checked(&extra.opened, &extra.sid, &low, &world, ambient.as_ref());
            match applied {
                Ok(Some(snapshot)) => rollback.push(snapshot),
                Ok(None) => {}
                Err(error) => {
                    restore_all(&mut rollback);
                    return Err(error);
                }
            }
            if extra.once {
                let snapshots = rollback.split_off(start);
                if !snapshots.is_empty() {
                    command_edits.push(grants::CommandAccess::new(
                        snapshots,
                        extra.sid_text.clone(),
                    ));
                }
            }
        }
        // A read-only toolchain root is a standing, targeted capability: it
        // is never labeled and never rolled back, because the Bot's shell must
        // keep reading it across commands. Credentials live beside these
        // directories, not inside them, and the list never names a mixed-use
        // parent. The root ACE is per Workspace SID, so it is applied on every
        // shell; the recursive walk is what the cache can skip.
        let root_sid_text = workspace_write_sid(&root.path);
        for path in toolchain {
            match OpenedPath::open(path) {
                Ok(opened) => {
                    if let Err(error) = apply_read_root(&opened, &root_sid) {
                        warnings.push(format!(
                            "the toolchain directory {} could not be read for the fence: {error}",
                            path.display()
                        ));
                        continue;
                    }
                    let stamp = root_stamp(path);
                    let cached = stamp.is_some_and(|stamp| {
                        FENCED_TOOLCHAINS
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .get(path)
                            .and_then(|by_sid| by_sid.get(&root_sid_text))
                            .is_some_and(|known| *known == stamp)
                    });
                    if cached {
                        continue;
                    }
                    if let Err(error) = fence_existing_read_children(&opened, &root_sid) {
                        // A tree too large or deep for the scan budget is a
                        // refusal: a read root the fence cannot prove is never
                        // exposed half-fenced.
                        if error.to_string().contains("exceeds the workspace") {
                            restore_all(&mut rollback);
                            return Err(error);
                        }
                        warnings.push(format!(
                            "the toolchain directory {} could not be read for the fence: {error}",
                            path.display()
                        ));
                    } else if let Some(stamp) = stamp {
                        FENCED_TOOLCHAINS
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .entry(path.clone())
                            .or_default()
                            .insert(root_sid_text.clone(), stamp);
                    }
                }
                Err(error) => warnings.push(format!(
                    "the toolchain directory {} could not be opened: {error}",
                    path.display()
                )),
            }
        }
        // Only the Computer's own configuration roots receive a mandatory
        // read label. User-sensitive directories are refused by the token and
        // by the file tools instead, so the daemon never writes an ACL into
        // `~/.ssh`, a keychain, or a browser profile.
        for path in hidden {
            if !apply_hidden_tree(path, &mut rollback, &mut warnings) {
                read_hiding_complete = false;
            }
        }

        #[cfg(feature = "test-support")]
        if FORCE_TOKEN_FAILURE.with(|forced| forced.replace(false)) {
            restore_all(&mut rollback);
            return Err(Win32Error::new(
                "CreateRestrictedToken",
                0,
                "forced token failure for the integration suite",
            ));
        }
        match RestrictedToken::new(
            &root_sid,
            &temporary_sid,
            &extras,
            &read_grant_sids,
            &low,
            &world,
            &users,
            &authenticated,
            &restricted_code,
        ) {
            Ok(token) => Ok(Self {
                token,
                warnings,
                root: root.path.clone(),
                read_hiding_complete,
                temporary_access: command_edits,
            }),
            Err(error) => {
                restore_all(&mut rollback);
                Err(error)
            }
        }
    }

    /// Non-fatal read-hiding diagnostics from initialization.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Whether every existing hidden object received the read label.
    pub fn read_hiding_complete(&self) -> bool {
        self.read_hiding_complete
    }

    /// Starts one command suspended in a Job, without resuming it.
    pub fn spawn(&self, command: &Command) -> Result<PreparedSandboxProcess, Win32Error> {
        for warning in &self.warnings {
            tracing::warn!(target: "neha::computer", event = "computer.fence.read_hiding", message = %warning);
        }
        let std_command = command.as_std();
        let program = std_command.get_program().to_str().ok_or_else(|| {
            Win32Error::new("CreateProcessAsUserW", 0, "the program is not UTF-8")
        })?;
        let mut arguments = Vec::new();
        for argument in std_command.get_args() {
            arguments.push(
                argument
                    .to_str()
                    .ok_or_else(|| {
                        Win32Error::new("CreateProcessAsUserW", 0, "an argument is not UTF-8")
                    })?
                    .to_owned(),
            );
        }
        // A read-restricted token cannot read the machine user's profile, so
        // roaming and local application data are redirected into the Bot's own
        // folder before the child starts. A program that keeps its settings
        // there then works without reaching the user's real profile. The
        // directory is inside the folder the fence already grants.
        let appdata = self.root.join(".appdata");
        // The Bot may have replaced the folder with a link since the folder was
        // scanned. Follow nothing: a link here would put the child's
        // application data where the fence does not grant it.
        if let Ok(metadata) = std::fs::symlink_metadata(&appdata) {
            use std::os::windows::fs::MetadataExt as _;
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(Win32Error::new(
                    "CreateDirectory",
                    0,
                    "the application-data folder is a link; remove it and run again",
                ));
            }
        }
        let roaming = appdata.join("Roaming");
        let local = appdata.join("Local");
        for directory in [&roaming, &local] {
            std::fs::create_dir_all(directory).map_err(|error| {
                Win32Error::new(
                    "CreateDirectory",
                    0,
                    format!("cannot create {}: {error}", directory.display()),
                )
            })?;
        }
        let mut environment = std_command
            .get_envs()
            .filter(|(key, _)| {
                !key.eq_ignore_ascii_case("APPDATA") && !key.eq_ignore_ascii_case("LOCALAPPDATA")
            })
            .filter_map(|(key, value)| {
                value.map(|value| (key.to_os_string(), value.to_os_string()))
            })
            .collect::<Vec<_>>();
        environment.push((
            std::ffi::OsString::from("APPDATA"),
            roaming.into_os_string(),
        ));
        environment.push((
            std::ffi::OsString::from("LOCALAPPDATA"),
            local.into_os_string(),
        ));
        let cwd = std_command
            .get_current_dir()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        let job = JobObject::create()
            .ok_or_else(|| Win32Error::last("CreateJobObjectW", "managed Windows shell"))?;
        let mut prepared = PreparedSandboxProcess::create(
            &self.token,
            program,
            &arguments,
            &environment,
            &cwd,
            job,
        )?;
        if let Err(error) = prepared.assign_job() {
            prepared.terminate();
            return Err(error);
        }
        Ok(prepared)
    }
}

/// Proves the token can run, write inside the root, and cannot write or delete
/// outside it. Read hiding is probed separately and remains best-effort.
pub fn probe_sandbox(
    root: &Path,
    temporary: &Path,
    hidden: &[PathBuf],
) -> Result<ProbeReport, Win32Error> {
    let control = root.join(format!(".neha-read-control-{}", std::process::id()));
    std::fs::write(&control, b"neha-read-control")
        .map_err(|error| Win32Error::new("probe_sandbox", 0, error.to_string()))?;
    let mut markers = Vec::new();
    let mut warnings = Vec::new();
    for directory in hidden {
        match create_read_marker(directory) {
            Ok((directory, marker)) => markers.push((directory, marker)),
            Err(error) => warnings.push(format!(
                "read hiding could not create a marker in {}: {error}",
                directory.display()
            )),
        }
    }
    // The probe passes no toolchain roots: it may not write an access-control
    // entry into the machine user's real home just to prove the fence.
    let sandbox = WindowsSandbox::new_with(root, temporary, Vec::new(), hidden, &[], &[])?;
    warnings.extend(sandbox.warnings().iter().cloned());
    let mut read_hidden = sandbox.read_hiding_complete() && markers.len() == hidden.len();

    let temporary_file = temporary.join(format!(".neha-temp-probe-{}", std::process::id()));
    let temporary_result = sandbox.capture(&write_probe_script(&temporary_file))?;
    let temporary_ok = temporary_result.status.success() && temporary_file.is_file();
    let _ = std::fs::remove_file(&temporary_file);
    if !temporary_ok {
        let stderr = String::from_utf8_lossy(&temporary_result.stderr);
        return Err(Win32Error::new(
            "probe_sandbox",
            0,
            format!("the restricted token cannot write inside its temporary directory: {stderr}"),
        ));
    }

    let inside = root.join(format!(".neha-fence-probe-{}", std::process::id()));
    let inside_result = sandbox.capture(&write_probe_script(&inside))?;
    let inside_ok = inside_result.status.success() && inside.is_file();
    let _ = std::fs::remove_file(&inside);
    if !inside_ok {
        let stderr = String::from_utf8_lossy(&inside_result.stderr);
        return Err(Win32Error::new(
            "probe_sandbox",
            0,
            format!("the restricted token cannot write inside its workspace: {stderr}"),
        ));
    }

    let outside = tempfile::tempdir()
        .map_err(|error| Win32Error::new("probe_sandbox", 0, error.to_string()))?;
    let outside_write_file = outside.path().join("write.txt");
    // A file outside every capability root must be unreadable: that is the
    // home-folder boundary the restricted token exists for. The file is made
    // by the daemon, so only the token's own rules can refuse it.
    let outside_read_file = outside.path().join("read.txt");
    std::fs::write(&outside_read_file, b"neha-read-refused")
        .map_err(|error| Win32Error::new("probe_sandbox", 0, error.to_string()))?;
    let outside_read = sandbox.capture(&read_probe_script(&outside_read_file))?;
    if outside_read.status.success() || outside_read.stdout == b"neha-read-refused" {
        return Err(Win32Error::new(
            "probe_sandbox",
            0,
            "the restricted token read outside its granted folders",
        ));
    }

    let outside_write = sandbox.capture(&write_probe_script(&outside_write_file))?;
    if outside_write.status.success() || outside_write_file.is_file() {
        return Err(Win32Error::new(
            "probe_sandbox",
            0,
            "the restricted token wrote outside its workspace",
        ));
    }
    let outside_delete_file = outside.path().join("delete.txt");
    std::fs::write(&outside_delete_file, b"outside")
        .map_err(|error| Win32Error::new("probe_sandbox", 0, error.to_string()))?;
    let outside_delete = sandbox.capture(&delete_probe_script(&outside_delete_file))?;
    if outside_delete.status.success() || !outside_delete_file.is_file() {
        return Err(Win32Error::new(
            "probe_sandbox",
            0,
            "the restricted token deleted outside its workspace",
        ));
    }

    let control_read = sandbox.capture(&read_probe_script(&control));
    match control_read {
        Ok(control) if control.status.success() && control.stdout == b"neha-read-control" => {
            for (directory, marker) in markers {
                match sandbox.capture(&read_probe_script(&marker)) {
                    Ok(read)
                        if read.status.code() == Some(5)
                            && String::from_utf8_lossy(&read.stderr).contains("ACCESS_DENIED") => {}
                    Ok(read) if read.status.success() => {
                        read_hidden = false;
                        warnings.push(format!(
                            "the Low-integrity shell can still read {}",
                            directory.display()
                        ));
                    }
                    Ok(read) => {
                        read_hidden = false;
                        warnings.push(format!(
                            "read hiding probe failed for {} with exit {}: {}",
                            directory.display(),
                            read.status
                                .code()
                                .map_or_else(|| "none".to_owned(), |code| code.to_string()),
                            String::from_utf8_lossy(&read.stderr)
                        ));
                    }
                    Err(error) => {
                        read_hidden = false;
                        warnings.push(format!(
                            "read hiding could not be probed for {}: {error}",
                            directory.display()
                        ));
                    }
                }
            }
        }
        Ok(control) => {
            read_hidden = false;
            warnings.push(format!(
                "the Low-integrity read control failed: {}",
                String::from_utf8_lossy(&control.stderr)
            ));
        }
        Err(error) => {
            read_hidden = false;
            warnings.push(format!("the Low-integrity read control failed: {error}"));
        }
    }
    Ok(ProbeReport {
        read_hidden,
        warnings,
    })
}

/// Forces the next fence initialization to fail at token creation.
#[cfg(feature = "test-support")]
pub fn force_next_token_failure() {
    FORCE_TOKEN_FAILURE.with(|forced| forced.set(true));
}

fn create_read_marker(directory: &Path) -> Result<(PathBuf, tempfile::TempPath), Win32Error> {
    let marker = tempfile::Builder::new()
        .prefix("neha-read-probe-")
        .tempfile_in(directory)
        .map_err(|error| Win32Error::new("probe_sandbox", 0, error.to_string()))?;
    let marker = marker.into_temp_path();
    std::fs::write(&marker, b"neha-read-probe")
        .map_err(|error| Win32Error::new("probe_sandbox", 0, error.to_string()))?;
    Ok((directory.to_path_buf(), marker))
}

impl WindowsSandbox {
    fn capture(&self, script: &str) -> Result<Capture, Win32Error> {
        let program = super::shell::resolve_probe_shell().ok_or_else(|| {
            Win32Error::new(
                "probe_sandbox",
                0,
                "no absolute PowerShell executable is available",
            )
        })?;
        let mut encoded_script = Vec::new();
        for unit in script.encode_utf16() {
            encoded_script.extend_from_slice(&unit.to_le_bytes());
        }
        let encoded_script = base64::engine::general_purpose::STANDARD.encode(encoded_script);
        let mut command = Command::new(program);
        command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-EncodedCommand",
                &encoded_script,
            ])
            .current_dir(&self.root)
            .env_clear()
            .env(
                "SystemRoot",
                std::env::var_os("SystemRoot").unwrap_or_default(),
            )
            .env("COMSPEC", std::env::var_os("COMSPEC").unwrap_or_default())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("TEMP", &self.root)
            .env("TMP", &self.root)
            .env("HOME", &self.root)
            .env("USERPROFILE", &self.root);
        let mut prepared = self.spawn(&command)?;
        prepared.resume()?;
        prepared.into_sync().wait()
    }
}

fn ps_literal(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}

fn write_probe_script(path: &Path) -> String {
    format!("[IO.File]::WriteAllText({}, 'probe')", ps_literal(path))
}

fn delete_probe_script(path: &Path) -> String {
    format!("[IO.File]::Delete({})", ps_literal(path))
}

fn read_probe_script(path: &Path) -> String {
    format!(
        "try {{ [Console]::Write([IO.File]::ReadAllText({})); exit 0 }} catch [System.UnauthorizedAccessException] {{ [Console]::Error.Write('ACCESS_DENIED'); exit 5 }} catch [System.Security.SecurityException] {{ [Console]::Error.Write('ACCESS_DENIED'); exit 5 }} catch {{ [Console]::Error.Write('PROBE_FAILED'); exit 6 }}",
        ps_literal(path)
    )
}

/// Refuses workspace objects whose inherited write grant could reach outside
/// the Bot folder or whose type the managed file tools do not accept.
/// Applies the fence to every entry a write root already holds.
///
/// The root's inheritable ACE covers children created after it; these existed
/// before it and need the explicit grant and Low label. The walk shares the
/// write-root scan's entry and depth limits and fails closed when a tree
/// exceeds them.
fn fence_existing_children(
    root: &OpenedPath,
    sid: &OwnedSid,
    low: &SidBuffer,
    world: &SidBuffer,
    rollback: &mut Vec<SecuritySnapshot>,
) -> Result<(), Win32Error> {
    let mut budget = super::fs::MAX_SCAN_ENTRIES;
    fence_directory(&root.path, 0, &mut budget, sid, low, world, rollback)
}

#[allow(clippy::too_many_arguments)]
fn fence_directory(
    path: &Path,
    depth: usize,
    budget: &mut usize,
    sid: &OwnedSid,
    low: &SidBuffer,
    world: &SidBuffer,
    rollback: &mut Vec<SecuritySnapshot>,
) -> Result<(), Win32Error> {
    if depth > super::fs::MAX_SCAN_DEPTH {
        return Err(Win32Error::new(
            "fence_write_root",
            0,
            format!("{} exceeds the workspace depth limit", path.display()),
        ));
    }
    let entries = std::fs::read_dir(path)
        .map_err(|error| Win32Error::new("read_dir", 0, error.to_string()))?;
    for entry in entries {
        if *budget == 0 {
            return Err(Win32Error::new(
                "fence_write_root",
                0,
                format!("{} exceeds the workspace entry limit", path.display()),
            ));
        }
        *budget -= 1;
        let entry = entry.map_err(|error| Win32Error::new("read_dir", 0, error.to_string()))?;
        let opened = OpenedPath::open(&entry.path())?;
        let directory = opened
            .file
            .metadata()
            .map_err(|error| Win32Error::new("GetFileInformationByHandle", 0, error.to_string()))?
            .is_dir();
        let applied = if directory {
            apply_write_root(&opened, sid, low, world)?
        } else {
            apply_write_file(&opened, sid, low, world)?
        };
        if let Some(snapshot) = applied {
            rollback.push(snapshot);
        }
        if directory {
            fence_directory(&opened.path, depth + 1, budget, sid, low, world, rollback)?;
        }
    }
    Ok(())
}

/// Applies the read capability to every entry a read-only root already held.
///
/// The root's inheritable ACE covers future children; these existed before
/// it. The walk shares the write-root scan's entry and depth limits and fails
/// closed when a tree exceeds them. An entry that cannot be opened is a
/// warning: it stays unreadable, which is the safe direction.
fn fence_existing_read_children(opened: &OpenedPath, sid: &OwnedSid) -> Result<(), Win32Error> {
    let mut budget = super::fs::MAX_SCAN_ENTRIES;
    fence_read_directory(&opened.path, 0, &mut budget, sid)
}

fn fence_read_directory(
    path: &Path,
    depth: usize,
    budget: &mut usize,
    sid: &OwnedSid,
) -> Result<(), Win32Error> {
    if depth > super::fs::MAX_SCAN_DEPTH {
        return Err(Win32Error::new(
            "fence_read_root",
            0,
            format!("{} exceeds the workspace depth limit", path.display()),
        ));
    }
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(target: "neha::computer", event = "computer.fence.read_root", %error,
                path = %path.display(), "cannot list a read-only root while fencing it");
            return Ok(());
        }
    };
    for entry in entries {
        if *budget == 0 {
            return Err(Win32Error::new(
                "fence_read_root",
                0,
                format!("{} exceeds the workspace entry limit", path.display()),
            ));
        }
        *budget -= 1;
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!(target: "neha::computer", event = "computer.fence.read_root", %error,
                    path = %path.display(), "cannot list a read-only root while fencing it");
                continue;
            }
        };
        let opened = match OpenedPath::open(&entry.path()) {
            Ok(opened) => opened,
            Err(error) => {
                tracing::warn!(target: "neha::computer", event = "computer.fence.read_root", %error,
                    path = %entry.path().display(), "cannot open an entry of a read-only root");
                continue;
            }
        };
        let directory = opened
            .file
            .metadata()
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false);
        if let Err(error) = if directory {
            apply_read_root(&opened, sid)
        } else {
            apply_read_file(&opened, sid)
        } {
            tracing::warn!(target: "neha::computer", event = "computer.fence.read_root", %error,
                path = %opened.path.display(), "cannot fence an entry of a read-only root");
            continue;
        }
        if directory {
            fence_read_directory(&opened.path, depth + 1, budget, sid)?;
        }
    }
    Ok(())
}

fn scan_write_root(root: &OpenedPath) -> Result<(), Win32Error> {
    let mut budget = super::fs::MAX_SCAN_ENTRIES;
    scan_write_directory(&root.path, 0, &mut budget)
}

fn scan_write_directory(path: &Path, depth: usize, budget: &mut usize) -> Result<(), Win32Error> {
    if depth > super::fs::MAX_SCAN_DEPTH {
        return Err(Win32Error::new(
            "scan_write_root",
            0,
            format!("{} exceeds the workspace depth limit", path.display()),
        ));
    }
    let entries = std::fs::read_dir(path)
        .map_err(|error| Win32Error::new("read_dir", 0, error.to_string()))?;
    for entry in entries {
        if *budget == 0 {
            return Err(Win32Error::new(
                "scan_write_root",
                0,
                format!("{} exceeds the workspace entry limit", path.display()),
            ));
        }
        *budget -= 1;
        let entry = entry.map_err(|error| Win32Error::new("read_dir", 0, error.to_string()))?;
        let path = entry.path();
        let opened = OpenedPath::open_metadata(&path)?;
        let mut information = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the verified object handle is live and `information` is a
        // valid output buffer of the recorded size.
        if unsafe { GetFileInformationByHandle(opened.handle(), &mut information) } == 0 {
            return Err(Win32Error::last(
                "GetFileInformationByHandle",
                path.display().to_string(),
            ));
        }
        if information.nNumberOfLinks > 1 {
            return Err(Win32Error::new(
                "scan_write_root",
                0,
                format!("{} has more than one hard link", path.display()),
            ));
        }
        let metadata = opened
            .file
            .metadata()
            .map_err(|error| Win32Error::new("GetFileInformationByHandle", 0, error.to_string()))?;
        if metadata.is_dir() {
            scan_write_directory(&opened.path, depth + 1, budget)?;
        } else if !metadata.is_file() {
            return Err(Win32Error::new(
                "scan_write_root",
                0,
                format!("{} is not a regular file or directory", path.display()),
            ));
        }
    }
    Ok(())
}

/// One captured probe process.
#[derive(Debug)]
pub struct Capture {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

struct RestrictedToken(usize);

impl RestrictedToken {
    /// Builds the token that fences reads and writes.
    ///
    /// The token has a restricting SID list and no `WRITE_RESTRICTED` flag: an
    /// ordinary restricted token performs both the normal access check and a
    /// restricting check for every access, reads included, so the machine
    /// user's home is unreadable even though the daemon user owns it. The
    /// restricting SIDs are the logon SID, `Everyone`, `BUILTIN\Users` (which
    /// is what system directories grant), and one capability SID per folder the
    /// Bot may reach.
    #[allow(clippy::too_many_arguments)]
    fn new(
        root_sid: &OwnedSid,
        temporary_sid: &OwnedSid,
        extras: &[grants::SelectedRoot],
        read_grant_sids: &[OwnedSid],
        low: &SidBuffer,
        world: &SidBuffer,
        users: &SidBuffer,
        authenticated: &SidBuffer,
        restricted_code: &SidBuffer,
    ) -> Result<Self, Win32Error> {
        let mut current = std::ptr::null_mut();
        // SAFETY: `GetCurrentProcess` is a pseudo-handle and `current` is a
        // valid out-pointer for the owned token handle.
        if unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT | TOKEN_ASSIGN_PRIMARY,
                &mut current,
            )
        } == 0
        {
            return Err(Win32Error::last("OpenProcessToken", "daemon token"));
        }
        let mut restricted = std::ptr::null_mut();
        let result = (|| -> Result<Self, Win32Error> {
            let logon = find_logon_sid(current)?;
            let mut restricting = vec![
                SID_AND_ATTRIBUTES {
                    Sid: logon.as_ptr(),
                    Attributes: 0,
                },
                SID_AND_ATTRIBUTES {
                    Sid: world.as_ptr(),
                    Attributes: 0,
                },
                SID_AND_ATTRIBUTES {
                    Sid: users.as_ptr(),
                    Attributes: 0,
                },
                SID_AND_ATTRIBUTES {
                    Sid: authenticated.as_ptr(),
                    Attributes: 0,
                },
                SID_AND_ATTRIBUTES {
                    Sid: restricted_code.as_ptr(),
                    Attributes: 0,
                },
                SID_AND_ATTRIBUTES {
                    Sid: root_sid.as_ptr(),
                    Attributes: 0,
                },
                SID_AND_ATTRIBUTES {
                    Sid: temporary_sid.as_ptr(),
                    Attributes: 0,
                },
            ];
            restricting.extend(extras.iter().map(|root| SID_AND_ATTRIBUTES {
                Sid: root.sid.as_ptr(),
                Attributes: 0,
            }));
            restricting.extend(read_grant_sids.iter().map(|sid| SID_AND_ATTRIBUTES {
                Sid: sid.as_ptr(),
                Attributes: 0,
            }));
            // SAFETY: `current` is the live daemon token, every restricting SID
            // points to a live SID allocation for the call, and `restricted`
            // receives the new owned token handle.
            if unsafe {
                CreateRestrictedToken(
                    current,
                    DISABLE_MAX_PRIVILEGE,
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    restricting.len() as u32,
                    restricting.as_ptr(),
                    &mut restricted,
                )
            } == 0
            {
                return Err(Win32Error::last(
                    "CreateRestrictedToken",
                    "managed shell token",
                ));
            }
            if restricted.is_null() {
                return Err(Win32Error::new(
                    "CreateRestrictedToken",
                    0,
                    "Windows returned no restricted token handle",
                ));
            }
            let token = Self(restricted as usize);
            set_integrity_level(&token, low)?;
            verify_integrity_level(&token, low)?;
            set_default_dacl(&token, root_sid)?;
            Ok(token)
        })();
        // SAFETY: `current` is the token handle opened above and is not used
        // after this cleanup.
        unsafe { CloseHandle(current) };
        result
    }

    fn handle(&self) -> HANDLE {
        self.0 as HANDLE
    }
}

impl Drop for RestrictedToken {
    fn drop(&mut self) {
        // SAFETY: this value owns the restricted token handle exactly once.
        unsafe { CloseHandle(self.0 as HANDLE) };
    }
}

fn find_logon_sid(token: HANDLE) -> Result<SidBuffer, Win32Error> {
    let mut needed = 0_u32;
    // SAFETY: the size query writes only `needed`; a null information pointer
    // with zero length is the documented query form.
    unsafe { GetTokenInformation(token, TokenGroups, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(Win32Error::last("GetTokenInformation", "TokenGroups size"));
    }
    let mut buffer = aligned_buffer(needed as usize);
    // SAFETY: the buffer has `needed` bytes and the query writes the variable
    // length `TOKEN_GROUPS` allocation into it.
    if unsafe {
        GetTokenInformation(
            token,
            TokenGroups,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(Win32Error::last("GetTokenInformation", "TokenGroups"));
    }
    // SAFETY: the buffer is aligned and large enough for the header Windows
    // wrote; the group array is traversed only within `needed` bytes.
    let groups = unsafe { &*(buffer.as_mut_ptr().cast::<TOKEN_GROUPS>()) };
    let count = groups.GroupCount as usize;
    // SAFETY: the first `SID_AND_ATTRIBUTES` starts eight bytes into the
    // variable-length `TOKEN_GROUPS` allocation Windows returned.
    let entries = unsafe {
        (groups as *const TOKEN_GROUPS)
            .cast::<u8>()
            .add(std::mem::offset_of!(TOKEN_GROUPS, Groups))
            .cast::<SID_AND_ATTRIBUTES>()
    };
    for index in 0..count {
        // SAFETY: `index` is below the count Windows returned and the array
        // starts inside the `needed`-byte allocation.
        let entry = unsafe { &*entries.add(index) };
        if entry.Attributes & (SE_GROUP_LOGON_ID as u32) != SE_GROUP_LOGON_ID as u32 {
            continue;
        }
        // SAFETY: `entry.Sid` is the live SID pointer Windows returned.
        let length = unsafe { GetLengthSid(entry.Sid) };
        if length == 0 {
            return Err(Win32Error::last("GetLengthSid", "logon SID"));
        }
        let copy = SidBuffer(vec![0_usize; byte_words(length as usize)]);
        // SAFETY: the destination has `length` bytes and `entry.Sid` is a live
        // SID of exactly the size `GetLengthSid` returned.
        if unsafe { CopySid(length, copy.as_ptr(), entry.Sid) } == 0 {
            return Err(Win32Error::last("CopySid", "logon SID"));
        }
        return Ok(copy);
    }
    Err(Win32Error::new(
        "GetTokenInformation",
        0,
        "the daemon token has no logon SID",
    ))
}

fn set_integrity_level(token: &RestrictedToken, low: &SidBuffer) -> Result<(), Win32Error> {
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: low.as_ptr(),
            Attributes: SE_GROUP_INTEGRITY as u32,
        },
    };
    // SAFETY: `token` is live and `label` contains a live Low SID for the call.
    // `TOKEN_MANDATORY_LABEL` stores a SID pointer, so the structure size is
    // the complete information-buffer length; the readback below verifies it.
    if unsafe {
        SetTokenInformation(
            token.handle(),
            TokenIntegrityLevel,
            std::ptr::from_ref(&label).cast(),
            std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32,
        )
    } == 0
    {
        return Err(Win32Error::last(
            "SetTokenInformation",
            "TokenIntegrityLevel (Low)",
        ));
    }
    Ok(())
}

fn verify_integrity_level(token: &RestrictedToken, low: &SidBuffer) -> Result<(), Win32Error> {
    let mut needed = 0_u32;
    // SAFETY: this is the documented size query for the token integrity label.
    unsafe {
        GetTokenInformation(
            token.handle(),
            TokenIntegrityLevel,
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if needed == 0 {
        return Err(Win32Error::last(
            "GetTokenInformation",
            "TokenIntegrityLevel readback size",
        ));
    }
    let mut buffer = aligned_buffer(needed as usize);
    // SAFETY: the aligned buffer has `needed` bytes for the returned label.
    if unsafe {
        GetTokenInformation(
            token.handle(),
            TokenIntegrityLevel,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(Win32Error::last(
            "GetTokenInformation",
            "TokenIntegrityLevel readback",
        ));
    }
    // SAFETY: Windows wrote a `TOKEN_MANDATORY_LABEL` into the aligned buffer.
    let label = unsafe { &*(buffer.as_mut_ptr().cast::<TOKEN_MANDATORY_LABEL>()) };
    if label.Label.Sid.is_null() {
        return Err(Win32Error::new(
            "GetTokenInformation",
            0,
            "the restricted token returned no integrity SID",
        ));
    }
    // SAFETY: both SIDs are live for the comparison.
    if unsafe { EqualSid(label.Label.Sid, low.as_ptr()) } == 0 {
        return Err(Win32Error::new(
            "GetTokenInformation",
            0,
            "the restricted token did not retain the Low integrity label",
        ));
    }
    Ok(())
}

fn set_default_dacl(token: &RestrictedToken, root_sid: &OwnedSid) -> Result<(), Win32Error> {
    let mut needed = 0_u32;
    // SAFETY: this is the documented size query for the token default DACL.
    unsafe {
        GetTokenInformation(
            token.handle(),
            TokenDefaultDacl,
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if needed == 0 {
        return Err(Win32Error::last(
            "GetTokenInformation",
            "TokenDefaultDacl size",
        ));
    }
    let mut buffer = aligned_buffer(needed as usize);
    // SAFETY: the aligned buffer has `needed` bytes for the returned structure.
    if unsafe {
        GetTokenInformation(
            token.handle(),
            TokenDefaultDacl,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(Win32Error::last("GetTokenInformation", "TokenDefaultDacl"));
    }
    // SAFETY: Windows wrote a `TOKEN_DEFAULT_DACL` into the aligned buffer.
    let current = unsafe { &*(buffer.as_mut_ptr().cast::<TOKEN_DEFAULT_DACL>()) };
    let entry = explicit_access(
        root_sid.as_ptr(),
        GRANT_ACCESS,
        FILE_ALL_ACCESS,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT,
    );
    let mut merged = std::ptr::null_mut();
    // SAFETY: the entry and old ACL are live for the call; `SetEntriesInAclW`
    // copies them into the owned ACL returned through `merged`.
    let result = unsafe { SetEntriesInAclW(1, &entry, current.DefaultDacl, &mut merged) };
    if result != ERROR_SUCCESS || merged.is_null() {
        if !merged.is_null() {
            // SAFETY: a non-null merged ACL is owned by this call.
            unsafe { LocalFree(merged.cast()) };
        }
        return Err(Win32Error::new(
            "SetEntriesInAclW",
            result,
            "token default DACL",
        ));
    }
    let information = TOKEN_DEFAULT_DACL {
        DefaultDacl: merged,
    };
    // SAFETY: the token is live and the structure points to the live merged ACL;
    // `SetTokenInformation` copies it before returning.
    let applied = unsafe {
        SetTokenInformation(
            token.handle(),
            TokenDefaultDacl,
            std::ptr::from_ref(&information).cast(),
            std::mem::size_of::<TOKEN_DEFAULT_DACL>() as u32,
        )
    };
    let apply_error = if applied == 0 {
        last_error_code()
    } else {
        ERROR_SUCCESS
    };
    // SAFETY: `merged` is the LocalAlloc allocation returned by
    // `SetEntriesInAclW` and is no longer referenced after the copy above.
    unsafe { LocalFree(merged.cast()) };
    if applied == 0 {
        return Err(Win32Error::new(
            "SetTokenInformation",
            apply_error,
            "TokenDefaultDacl",
        ));
    }
    Ok(())
}

struct SidBuffer(Vec<usize>);

impl SidBuffer {
    fn as_ptr(&self) -> windows_sys::Win32::Security::PSID {
        self.0.as_ptr().cast_mut().cast()
    }
}

struct OwnedSid(HLOCAL);

impl OwnedSid {
    fn as_ptr(&self) -> windows_sys::Win32::Security::PSID {
        self.0.cast()
    }
}

impl Drop for OwnedSid {
    fn drop(&mut self) {
        // SAFETY: `ConvertStringSidToSidW` allocated this SID with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

fn parse_sid(text: &str) -> Result<OwnedSid, Win32Error> {
    let wide = wide(text);
    let mut sid = std::ptr::null_mut();
    // SAFETY: `wide` is a terminated SID string and `sid` is a valid out-pointer.
    if unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) } == 0 {
        return Err(Win32Error::last("ConvertStringSidToSidW", text));
    }
    Ok(OwnedSid(sid.cast()))
}

fn well_known_sid(
    kind: windows_sys::Win32::Security::WELL_KNOWN_SID_TYPE,
) -> Result<SidBuffer, Win32Error> {
    let sid = SidBuffer(vec![0_usize; byte_words(SECURITY_MAX_SID_SIZE as usize)]);
    let mut size = SECURITY_MAX_SID_SIZE;
    // SAFETY: the destination has `SECURITY_MAX_SID_SIZE` bytes and `size` is
    // the documented in/out capacity.
    if unsafe { CreateWellKnownSid(kind, std::ptr::null_mut(), sid.as_ptr(), &mut size) } == 0 {
        return Err(Win32Error::last(
            "CreateWellKnownSid",
            format!("type {kind}"),
        ));
    }
    Ok(sid)
}

fn aligned_buffer(bytes: usize) -> Vec<usize> {
    vec![0_usize; byte_words(bytes)]
}

fn byte_words(bytes: usize) -> usize {
    bytes.div_ceil(std::mem::size_of::<usize>())
}

fn wide(text: &str) -> Vec<u16> {
    let mut wide = text.encode_utf16().collect::<Vec<_>>();
    wide.push(0);
    wide
}

fn dos_path(text: &str) -> String {
    if let Some(unc) = text.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{unc}")
    } else if let Some(stripped) = text.strip_prefix("\\\\?\\") {
        stripped.to_owned()
    } else {
        text.to_owned()
    }
}

fn explicit_access(
    sid: windows_sys::Win32::Security::PSID,
    mode: windows_sys::Win32::Security::Authorization::ACCESS_MODE,
    permissions: u32,
    inheritance: u32,
) -> EXPLICIT_ACCESS_W {
    EXPLICIT_ACCESS_W {
        grfAccessPermissions: permissions,
        grfAccessMode: mode,
        grfInheritance: inheritance,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.cast(),
        },
    }
}

struct SecuritySnapshot {
    path: PathBuf,
    file: std::fs::File,
    dacl: *mut ACL,
    sacl: *mut ACL,
    descriptor: HLOCAL,
    /// Whether the object is a directory; its fence ACE carries inheritance
    /// bits and the file variant does not.
    directory: bool,
}

// SAFETY: the snapshot exclusively owns the LocalAlloc descriptor and file.
// The ACL pointers borrow that allocation. Neither is thread-affine.
unsafe impl Send for SecuritySnapshot {}

impl Drop for SecuritySnapshot {
    fn drop(&mut self) {
        if !self.descriptor.is_null() {
            // SAFETY: `GetSecurityInfo` allocated the descriptor and the
            // ACL pointers inside it are not freed separately.
            unsafe { LocalFree(self.descriptor) };
        }
    }
}

impl SecuritySnapshot {
    fn restore(&self) -> Result<(), Win32Error> {
        // SAFETY: the snapshot keeps the verified object handle open, and both
        // ACL pointers belong to the live descriptor allocation.
        let result = unsafe {
            SetSecurityInfo(
                self.file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                self.dacl,
                self.sacl,
            )
        };
        if result == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(Win32Error::new(
                "SetSecurityInfo",
                result,
                format!("restoring {}", self.path.display()),
            ))
        }
    }
}

fn restore_all(snapshots: &mut Vec<SecuritySnapshot>) {
    while let Some(snapshot) = snapshots.pop() {
        if let Err(error) = snapshot.restore() {
            tracing::error!(target: "neha::computer", event = "computer.fence.rollback_failed", error = %error);
        }
    }
}

fn read_security(opened: &OpenedPath) -> Result<SecuritySnapshot, Win32Error> {
    read_security_at(&opened.file, &opened.path)
}

fn read_security_at(file: &std::fs::File, path: &Path) -> Result<SecuritySnapshot, Win32Error> {
    let mut owner = std::ptr::null_mut();
    let mut group = std::ptr::null_mut();
    let mut dacl = std::ptr::null_mut();
    let mut sacl = std::ptr::null_mut();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: every out-pointer is valid for the call and the returned
    // descriptor owns the DACL/SACL pointers until the snapshot is dropped.
    let result = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
            &mut owner,
            &mut group,
            &mut dacl,
            &mut sacl,
            &mut descriptor,
        )
    };
    if result != ERROR_SUCCESS {
        return Err(Win32Error::new(
            "GetSecurityInfo",
            result,
            path.display().to_string(),
        ));
    }
    if descriptor.is_null() {
        return Err(Win32Error::new(
            "GetSecurityInfo",
            0,
            format!("{} returned no security descriptor", path.display()),
        ));
    }
    let file = match file.try_clone() {
        Ok(file) => file,
        Err(error) => {
            // SAFETY: `GetSecurityInfo` allocated the descriptor and no
            // snapshot owns it on this error path.
            unsafe { LocalFree(descriptor.cast()) };
            return Err(Win32Error::new("DuplicateHandle", 0, error.to_string()));
        }
    };
    let directory = file
        .metadata()
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false);
    Ok(SecuritySnapshot {
        path: path.to_owned(),
        file,
        dacl,
        sacl,
        descriptor: descriptor.cast(),
        directory,
    })
}

/// Grants one standing read-only capability on a toolchain directory.
///
/// The directory keeps every other descriptor it had: this adds one
/// inheritable read ACE for the Workspace's capability SID and changes no
/// label. It is idempotent, so every shell start is cheap after the first.
fn apply_read_root(opened: &OpenedPath, sid: &OwnedSid) -> Result<(), Win32Error> {
    apply_read_object(opened, sid, SUB_CONTAINERS_AND_OBJECTS_INHERIT)
}

/// Applies the read capability to one file a read-only root already held.
fn apply_read_file(opened: &OpenedPath, sid: &OwnedSid) -> Result<(), Win32Error> {
    apply_read_object(opened, sid, 0)
}

fn apply_read_object(opened: &OpenedPath, sid: &OwnedSid, inherit: u32) -> Result<(), Win32Error> {
    let snapshot = read_security(opened)?;
    let already = has_exact_entry(
        snapshot.dacl,
        ACCESS_ALLOWED_ACE_TYPE,
        inherit,
        READ_GRANT,
        sid.as_ptr(),
    ) || has_exact_entry(
        snapshot.dacl,
        ACCESS_ALLOWED_ACE_TYPE,
        inherit,
        READ_WRITE_GRANT,
        sid.as_ptr(),
    );
    if already {
        return Ok(());
    }
    let entry = explicit_access(sid.as_ptr(), GRANT_ACCESS, READ_GRANT, inherit);
    let mut merged = std::ptr::null_mut();
    // SAFETY: the entry and old ACL are live for the call; the returned ACL is
    // a separate LocalAlloc allocation freed below.
    let result = unsafe { SetEntriesInAclW(1, &entry, snapshot.dacl, &mut merged) };
    if result != ERROR_SUCCESS || merged.is_null() {
        if !merged.is_null() {
            // SAFETY: a non-null merged ACL is owned by this call.
            unsafe { LocalFree(merged.cast()) };
        }
        return Err(Win32Error::new(
            "SetEntriesInAclW",
            result,
            opened.path.display().to_string(),
        ));
    }
    // SAFETY: the verified handle and the merged ACL stay live until Windows
    // copies them. Only the DACL changes; the label and owner are untouched.
    let applied = unsafe {
        SetSecurityInfo(
            opened.handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            merged,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: `merged` is the LocalAlloc ACL returned by SetEntriesInAclW.
    unsafe { LocalFree(merged.cast()) };
    if applied != ERROR_SUCCESS {
        return Err(Win32Error::new(
            "SetSecurityInfo",
            applied,
            opened.path.display().to_string(),
        ));
    }
    Ok(())
}

fn apply_write_root(
    opened: &OpenedPath,
    sid: &OwnedSid,
    low: &SidBuffer,
    world: &SidBuffer,
) -> Result<Option<SecuritySnapshot>, Win32Error> {
    apply_write_root_checked(opened, sid, low, world, None)
}

fn apply_write_root_checked(
    opened: &OpenedPath,
    sid: &OwnedSid,
    low: &SidBuffer,
    world: &SidBuffer,
    ambient: Option<&grants::Ambient>,
) -> Result<Option<SecuritySnapshot>, Win32Error> {
    apply_object(
        opened,
        sid,
        low,
        world,
        ambient,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT,
    )
}

/// Applies the fence to one file a write root already held.
///
/// A file is not a container: its ACE and label carry no inheritance bits and
/// it has no children whose deletion a deny ACE would guard.
fn apply_write_file(
    opened: &OpenedPath,
    sid: &OwnedSid,
    low: &SidBuffer,
    world: &SidBuffer,
) -> Result<Option<SecuritySnapshot>, Win32Error> {
    apply_object(opened, sid, low, world, None, 0)
}

#[allow(clippy::too_many_arguments)]
fn apply_object(
    opened: &OpenedPath,
    sid: &OwnedSid,
    low: &SidBuffer,
    world: &SidBuffer,
    ambient: Option<&grants::Ambient>,
    inherit: u32,
) -> Result<Option<SecuritySnapshot>, Win32Error> {
    let path = &opened.path;
    let snapshot = read_security(opened)?;
    if let Some(ambient) = ambient {
        ambient.check(&snapshot)?;
    }
    let container = inherit != 0;
    let has_allow = has_exact_entry(
        snapshot.dacl,
        ACCESS_ALLOWED_ACE_TYPE,
        inherit,
        READ_WRITE_GRANT,
        sid.as_ptr(),
    );
    let has_deny = container
        && has_exact_entry(
            snapshot.dacl,
            ACCESS_DENIED_ACE_TYPE,
            CONTAINER_INHERIT_ACE,
            FILE_DELETE_CHILD,
            world.as_ptr(),
        );
    if has_allow
        && (!container || has_deny)
        && has_exact_entry(
            snapshot.sacl,
            SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            inherit,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            low.as_ptr(),
        )
    {
        return Ok(None);
    }
    let mut entries = Vec::new();
    if !has_deny && container {
        entries.push(explicit_access(
            world.as_ptr(),
            DENY_ACCESS,
            FILE_DELETE_CHILD,
            CONTAINER_INHERIT_ACE,
        ));
    }
    if !has_allow {
        // A fence written by an earlier release granted writes only. Its ACE
        // stays and this one adds the read half; an update needs no cleanup.
        entries.push(explicit_access(
            sid.as_ptr(),
            GRANT_ACCESS,
            READ_WRITE_GRANT,
            inherit,
        ));
    }
    let mut merged = std::ptr::null_mut();
    // SAFETY: both entries and the old ACL are live for the call; the returned
    // ACL is a separate LocalAlloc allocation freed below.
    let result = unsafe {
        SetEntriesInAclW(
            entries.len() as u32,
            entries.as_ptr(),
            snapshot.dacl,
            &mut merged,
        )
    };
    if result != ERROR_SUCCESS || merged.is_null() {
        if !merged.is_null() {
            // SAFETY: a non-null merged ACL is owned by this call.
            unsafe { LocalFree(merged.cast()) };
        }
        return Err(Win32Error::new(
            "SetEntriesInAclW",
            result,
            path.display().to_string(),
        ));
    }
    let label = match build_label_acl(low, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP, inherit) {
        Ok(label) => label,
        Err(error) => {
            // SAFETY: `merged` is the LocalAlloc ACL returned above and no
            // later call references it on this error path.
            unsafe { LocalFree(merged.cast()) };
            return Err(error);
        }
    };
    // SAFETY: the verified object handle and both ACLs stay live until Windows
    // copies them. This is the one DACL|LABEL apply for the root.
    let applied = unsafe {
        SetSecurityInfo(
            opened.handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            merged,
            label.as_ptr().cast(),
        )
    };
    // SAFETY: `merged` is the LocalAlloc ACL returned by SetEntriesInAclW.
    unsafe { LocalFree(merged.cast()) };
    if applied != ERROR_SUCCESS {
        return Err(Win32Error::new(
            "SetSecurityInfo",
            applied,
            path.display().to_string(),
        ));
    }
    Ok(Some(snapshot))
}

fn apply_hidden_tree(
    path: &Path,
    rollback: &mut Vec<SecuritySnapshot>,
    warnings: &mut Vec<String>,
) -> bool {
    let opened = match OpenedPath::open(path) {
        Ok(opened) => opened,
        Err(error) => {
            warnings.push(format!(
                "read hiding cannot inspect {}: {error}",
                path.display()
            ));
            return false;
        }
    };
    let mut complete = true;
    let mut remaining = MAX_HIDDEN_TREE_ENTRIES;
    visit_hidden_path(
        &opened,
        0,
        &mut remaining,
        &mut complete,
        rollback,
        warnings,
    );
    complete
}

fn visit_hidden_path(
    opened: &OpenedPath,
    depth: usize,
    remaining: &mut usize,
    complete: &mut bool,
    rollback: &mut Vec<SecuritySnapshot>,
    warnings: &mut Vec<String>,
) {
    let path = &opened.path;
    if depth > MAX_HIDDEN_TREE_DEPTH || *remaining == 0 {
        warnings.push(format!(
            "read hiding reached its tree limit at {}",
            path.display()
        ));
        *complete = false;
        return;
    }
    *remaining -= 1;
    let metadata = match opened.file.metadata() {
        Ok(metadata) => metadata,
        Err(error) => {
            warnings.push(format!(
                "read hiding cannot inspect {}: {error}",
                path.display()
            ));
            *complete = false;
            return;
        }
    };
    if super::fs::is_reparse_point(&metadata) {
        warnings.push(format!(
            "read hiding refuses the reparse point {}",
            path.display()
        ));
        *complete = false;
        return;
    }
    match apply_hidden_label(opened) {
        Ok(Some(snapshot)) => rollback.push(snapshot),
        Ok(None) => {}
        Err(error) => {
            warnings.push(format!(
                "read hiding is unavailable for {}: {error}",
                path.display()
            ));
            *complete = false;
        }
    }
    if !metadata.is_dir() {
        return;
    }
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => {
            warnings.push(format!(
                "read hiding cannot list {}: {error}",
                path.display()
            ));
            *complete = false;
            return;
        }
    };
    for entry in entries {
        if *remaining == 0 {
            warnings.push(format!(
                "read hiding reached its tree limit at {}",
                path.display()
            ));
            *complete = false;
            break;
        }
        match entry {
            Ok(entry) => match OpenedPath::open(&entry.path()) {
                Ok(opened) => {
                    visit_hidden_path(&opened, depth + 1, remaining, complete, rollback, warnings)
                }
                Err(error) => {
                    warnings.push(format!(
                        "read hiding cannot open an entry in {}: {error}",
                        path.display()
                    ));
                    *complete = false;
                }
            },
            Err(error) => {
                warnings.push(format!(
                    "read hiding cannot inspect an entry in {}: {error}",
                    path.display()
                ));
                *complete = false;
            }
        }
    }
}

fn apply_hidden_label(opened: &OpenedPath) -> Result<Option<SecuritySnapshot>, Win32Error> {
    let path = &opened.path;
    let snapshot = read_security(opened)?;
    let medium = well_known_sid(WinMediumLabelSid)?;
    let inheritance = if opened
        .file
        .metadata()
        .map_err(|error| Win32Error::new("GetFileInformationByHandle", 0, error.to_string()))?
        .is_dir()
    {
        SUB_CONTAINERS_AND_OBJECTS_INHERIT
    } else {
        0
    };
    if has_exact_entry(
        snapshot.sacl,
        SYSTEM_MANDATORY_LABEL_ACE_TYPE,
        inheritance,
        HIDDEN_LABEL_POLICY,
        medium.as_ptr(),
    ) {
        return Ok(None);
    }
    let label = build_label_acl(&medium, HIDDEN_LABEL_POLICY, inheritance)?;
    // SAFETY: the verified object handle and label are live for the call;
    // Windows copies the ACL.
    let applied = unsafe {
        SetSecurityInfo(
            opened.handle(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            label.as_ptr().cast(),
        )
    };
    if applied != ERROR_SUCCESS {
        return Err(Win32Error::new(
            "SetSecurityInfo",
            applied,
            format!("read label for {}", path.display()),
        ));
    }
    Ok(Some(snapshot))
}

fn build_label_acl(
    sid: &SidBuffer,
    policy: u32,
    inheritance: u32,
) -> Result<Vec<usize>, Win32Error> {
    // SAFETY: the SID is a live Windows SID allocation.
    let sid_length = unsafe { GetLengthSid(sid.as_ptr()) };
    if sid_length == 0 {
        return Err(Win32Error::last("GetLengthSid", "mandatory label"));
    }
    let bytes = 8 + 8 + sid_length as usize;
    let mut acl = vec![0_usize; byte_words(bytes)];
    // SAFETY: the allocation has `bytes` bytes and is aligned for an ACL.
    if unsafe { InitializeAcl(acl.as_mut_ptr().cast(), bytes as u32, ACL_REVISION) } == 0 {
        return Err(Win32Error::last("InitializeAcl", "mandatory label"));
    }
    // SAFETY: the ACL is live and the label SID is copied into the ACE.
    if unsafe {
        AddMandatoryAce(
            acl.as_mut_ptr().cast(),
            ACL_REVISION,
            inheritance,
            policy,
            sid.as_ptr(),
        )
    } == 0
    {
        return Err(Win32Error::last("AddMandatoryAce", "mandatory label"));
    }
    Ok(acl)
}

fn has_exact_entry(
    acl: *const ACL,
    ace_type: u32,
    flags: u32,
    mask: u32,
    sid: windows_sys::Win32::Security::PSID,
) -> bool {
    if acl.is_null() {
        return false;
    }
    // SAFETY: the ACL pointer belongs to a live security descriptor or label
    // allocation; all reads are bounded by its recorded size.
    let header = unsafe { &*acl };
    let size = header.AclSize as usize;
    if !(8..=1_048_576).contains(&size) {
        return false;
    }
    let bytes = acl.cast::<u8>();
    let mut offset = 8_usize;
    for _ in 0..header.AceCount {
        if offset + 4 > size {
            return false;
        }
        // SAFETY: the four-byte ACE header lies inside the ACL allocation;
        // `read_unaligned` avoids assuming an alignment stronger than the API.
        let (found_type, found_flags, ace_size) = unsafe {
            (
                u32::from(*bytes.add(offset)),
                u32::from(*bytes.add(offset + 1)),
                u16::from_le_bytes([*bytes.add(offset + 2), *bytes.add(offset + 3)]) as usize,
            )
        };
        if ace_size < 8 || offset + ace_size > size {
            return false;
        }
        if found_type == ace_type && found_flags == flags {
            // SAFETY: the mask and inline SID are inside this ACE. The SID is
            // DWORD-aligned by the ACL format and is compared without copying.
            let found_mask =
                unsafe { std::ptr::read_unaligned(bytes.add(offset + 4).cast::<u32>()) };
            if found_mask == mask {
                let found_sid = unsafe { bytes.add(offset + 8).cast_mut().cast() };
                // SAFETY: both pointers are live SIDs for this comparison.
                if unsafe { EqualSid(found_sid, sid) } != 0 {
                    return true;
                }
            }
        }
        offset += ace_size;
    }
    false
}

struct OpenedPath {
    path: PathBuf,
    file: std::fs::File,
}

impl OpenedPath {
    fn open(path: &Path) -> Result<Self, Win32Error> {
        Self::open_with_access(path, WRITE_DAC | WRITE_OWNER)
    }

    fn open_metadata(path: &Path) -> Result<Self, Win32Error> {
        Self::open_with_access(path, 0)
    }

    fn open_with_access(path: &Path, extra_access: u32) -> Result<Self, Win32Error> {
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | READ_CONTROL | extra_access)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|error| {
                Win32Error::new(
                    "CreateFileW",
                    error.raw_os_error().unwrap_or(0) as u32,
                    error.to_string(),
                )
            })?;
        let mut information = FILE_ATTRIBUTE_TAG_INFO::default();
        // SAFETY: the file owns a live handle and `information` is a valid output
        // buffer of the recorded size for `FileAttributeTagInfo`.
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileAttributeTagInfo,
                std::ptr::from_mut(&mut information).cast(),
                std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        } == 0
        {
            return Err(Win32Error::last(
                "GetFileInformationByHandleEx",
                path.display().to_string(),
            ));
        }
        if information.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(Win32Error::new(
                "GetFileInformationByHandleEx",
                0,
                format!("{} is a reparse point", path.display()),
            ));
        }
        let mut buffer = vec![0_u16; 32_768];
        // SAFETY: the file owns a live handle and the output buffer has the recorded
        // capacity. `FILE_NAME_NORMALIZED | VOLUME_NAME_DOS` is flags zero.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                0,
            )
        };
        if length == 0 {
            return Err(Win32Error::last(
                "GetFinalPathNameByHandleW",
                path.display().to_string(),
            ));
        }
        if length as usize >= buffer.len() {
            return Err(Win32Error::new(
                "GetFinalPathNameByHandleW",
                0,
                "the canonical path is too long",
            ));
        }
        let canonical = String::from_utf16(&buffer[..length as usize])
            .map_err(|_| Win32Error::new("GetFinalPathNameByHandleW", 0, "path is not UTF-16"))?;
        let canonical = dos_path(&canonical);
        Ok(Self {
            path: PathBuf::from(canonical),
            file,
        })
    }

    fn handle(&self) -> HANDLE {
        self.file.as_raw_handle()
    }
}

/// Verifies every component of an absolute directory path without following a
/// reparse point, then returns the final path derived from its own handle.
pub fn verified_directory_path(path: &Path) -> Result<PathBuf, Win32Error> {
    walk_verified_directory(path, false)
}

/// Creates missing directory components one at a time under an already
/// verified parent, then returns the final path derived from its own handle.
pub fn create_verified_directory(path: &Path) -> Result<PathBuf, Win32Error> {
    walk_verified_directory(path, true)
}

fn walk_verified_directory(path: &Path, create_missing: bool) -> Result<PathBuf, Win32Error> {
    if !path.is_absolute() {
        return Err(Win32Error::new(
            "verify_path",
            0,
            "the directory path is not absolute",
        ));
    }
    let mut current = PathBuf::new();
    let mut opened = None;
    let mut components = path.components().peekable();
    while let Some(component) = components.next() {
        match component {
            Component::Prefix(_) => {
                current.push(component);
                if matches!(components.peek(), Some(Component::RootDir)) {
                    current.push(components.next().expect("the peeked root component"));
                }
            }
            Component::RootDir | Component::Normal(_) => {
                current.push(component);
            }
            Component::CurDir => continue,
            Component::ParentDir => {
                return Err(Win32Error::new(
                    "verify_path",
                    0,
                    "the directory path contains a parent component",
                ));
            }
        }
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if super::fs::is_reparse_point(&metadata) || !metadata.is_dir() {
                    return Err(Win32Error::new(
                        "verify_path",
                        0,
                        format!("{} is not an ordinary directory", current.display()),
                    ));
                }
            }
            Err(error) if create_missing && error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&current).map_err(|error| {
                    Win32Error::new(
                        "create_dir",
                        error.raw_os_error().unwrap_or(0) as u32,
                        error.to_string(),
                    )
                })?;
            }
            Err(error) => {
                return Err(Win32Error::new(
                    "symlink_metadata",
                    error.raw_os_error().unwrap_or(0) as u32,
                    error.to_string(),
                ));
            }
        }
        let candidate = OpenedPath::open_metadata(&current)?;
        opened = Some(candidate);
    }
    opened
        .map(|opened| opened.path)
        .ok_or_else(|| Win32Error::new("verify_path", 0, "the directory path is empty"))
}

/// A suspended child already assigned to its kill-on-close Job.
pub struct PreparedSandboxProcess {
    pid: u32,
    job: JobObject,
    process: Option<usize>,
    thread: Option<usize>,
    stdout: Option<usize>,
    stderr: Option<usize>,
    /// The parent's write end of the child's standard input.
    ///
    /// An action closes it at once, because no one writes to an action. A
    /// managed session keeps it so `process_write` can deliver its input.
    stdin: Option<usize>,
}

/// One resumed Windows sandbox session: its streams, its input writer, its
/// exit future, and the Job that owns its whole process tree.
pub struct RunningSession {
    pub pid: u32,
    /// The parent's write end of the session's standard input.
    pub stdin: Option<std::fs::File>,
    pub stdout: Option<super::process::BoxedRead>,
    pub stderr: Option<super::process::BoxedRead>,
    pub wait: super::process::BoxedWait,
    /// The Job that ends the session's tree when it is dropped.
    pub job: JobObject,
}

impl PreparedSandboxProcess {
    fn create(
        token: &RestrictedToken,
        program: &str,
        arguments: &[String],
        environment: &[(std::ffi::OsString, std::ffi::OsString)],
        cwd: &Path,
        job: JobObject,
    ) -> Result<Self, Win32Error> {
        let program = dos_path(program);
        let program_wide = wide(&program);
        let mut command_line = wide(&command_line(&program, arguments));
        let environment = encode_environment(environment);
        let cwd_wide = wide(&dos_path(&cwd.to_string_lossy()));
        let (stdin_read, stdin_write) = create_pipe()?;
        let (stdout_read, stdout_write) = create_pipe().inspect_err(|_| {
            // SAFETY: the first pipe's two handles are owned by this call.
            unsafe {
                CloseHandle(stdin_read);
                CloseHandle(stdin_write);
            }
        })?;
        let (stderr_read, stderr_write) = match create_pipe() {
            Ok(pipes) => pipes,
            Err(error) => {
                // SAFETY: the first two pipes' four handles are owned here.
                unsafe {
                    CloseHandle(stdin_read);
                    CloseHandle(stdin_write);
                    CloseHandle(stdout_read);
                    CloseHandle(stdout_write);
                }
                return Err(error);
            }
        };
        for handle in [stdin_read, stdout_write, stderr_write] {
            // SAFETY: each handle is one of the live pipe ends just created.
            if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) }
                == 0
            {
                let error = last_error_code();
                // SAFETY: all six handles are owned by this call and are closed
                // exactly once on this error path.
                unsafe {
                    CloseHandle(stdin_read);
                    CloseHandle(stdin_write);
                    CloseHandle(stdout_read);
                    CloseHandle(stdout_write);
                    CloseHandle(stderr_read);
                    CloseHandle(stderr_write);
                }
                return Err(Win32Error::new(
                    "SetHandleInformation",
                    error,
                    "anonymous pipe",
                ));
            }
        }
        let handles = [stdin_read, stdout_write, stderr_write];
        let attributes = match ProcThreadAttributeList::new(&handles) {
            Ok(attributes) => attributes,
            Err(error) => {
                // SAFETY: all six pipe handles are owned by this call.
                unsafe {
                    CloseHandle(stdin_read);
                    CloseHandle(stdin_write);
                    CloseHandle(stdout_read);
                    CloseHandle(stdout_write);
                    CloseHandle(stderr_read);
                    CloseHandle(stderr_write);
                }
                return Err(error);
            }
        };
        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW,
                wShowWindow: SW_HIDE,
                hStdInput: stdin_read,
                hStdOutput: stdout_write,
                hStdError: stderr_write,
                ..Default::default()
            },
            lpAttributeList: attributes.raw,
        };
        let mut information = PROCESS_INFORMATION::default();
        // SAFETY: the token, command line, environment, cwd, startup record,
        // and process-information out-pointer are all live for the call. The
        // child starts suspended and inherits only the marked pipe ends.
        let created = unsafe {
            CreateProcessAsUserW(
                token.handle(),
                program_wide.as_ptr(),
                command_line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                environment.as_ptr().cast(),
                cwd_wide.as_ptr(),
                std::ptr::from_ref(&startup).cast::<STARTUPINFOW>(),
                &mut information,
            )
        };
        let create_error = if created == 0 {
            last_error_code()
        } else {
            ERROR_SUCCESS
        };
        // An action's parent never speaks through stdin, and the parent must
        // not keep the child's stdout/stderr writers open after the spawn. The
        // stdin writer stays in this value: a managed session writes through
        // it, and every other caller drops it with this value.
        // SAFETY: these are the parent copies of the pipe ends; the child
        // inherited the three ends marked above.
        unsafe {
            CloseHandle(stdin_read);
            CloseHandle(stdout_write);
            CloseHandle(stderr_write);
        }
        if created == 0 {
            // SAFETY: the two remaining read handles are owned by this call.
            unsafe {
                CloseHandle(stdin_write);
                CloseHandle(stdout_read);
                CloseHandle(stderr_read);
            }
            return Err(Win32Error::new(
                "CreateProcessAsUserW",
                create_error,
                format!("{program} in {}", cwd.display()),
            ));
        }
        if information.hProcess.is_null() || information.hThread.is_null() {
            // SAFETY: the non-null handles are owned by this call; terminate a
            // process Windows created before closing every remaining handle.
            unsafe {
                if !information.hProcess.is_null() {
                    TerminateProcess(information.hProcess, 1);
                    CloseHandle(information.hProcess);
                }
                if !information.hThread.is_null() {
                    CloseHandle(information.hThread);
                }
                CloseHandle(stdout_read);
                CloseHandle(stderr_read);
                CloseHandle(stdin_write);
            }
            return Err(Win32Error::new(
                "CreateProcessAsUserW",
                0,
                "Windows returned no process or primary thread handle",
            ));
        }
        Ok(Self {
            pid: information.dwProcessId,
            job,
            process: (!information.hProcess.is_null()).then_some(information.hProcess as usize),
            thread: (!information.hThread.is_null()).then_some(information.hThread as usize),
            stdout: (!stdout_read.is_null()).then_some(stdout_read as usize),
            stderr: (!stderr_read.is_null()).then_some(stderr_read as usize),
            stdin: (!stdin_write.is_null()).then_some(stdin_write as usize),
        })
    }

    /// Assigns the suspended child to the shared kill-on-close Job.
    pub fn assign_job(&mut self) -> Result<(), Win32Error> {
        let process = self.process.ok_or_else(|| {
            Win32Error::new(
                "AssignProcessToJobObject",
                0,
                "the child has no process handle",
            )
        })?;
        // SAFETY: the child is live and suspended, and `process` is its owned
        // handle with the rights CreateProcessAsUserW returned.
        if !unsafe { self.job.assign(process as RawHandle) } {
            return Err(Win32Error::last(
                "AssignProcessToJobObject",
                format!("pid {}", self.pid),
            ));
        }
        Ok(())
    }

    /// The Job clone the runtime publishes before resuming the child.
    pub fn job(&self) -> JobObject {
        self.job.clone()
    }

    /// The suspended child's process id.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Starts the child's primary thread after the runtime published its Job.
    pub fn resume(&mut self) -> Result<(), Win32Error> {
        let thread = self.thread.ok_or_else(|| {
            Win32Error::new("ResumeThread", 0, "the child has no primary thread handle")
        })?;
        // SAFETY: this is the live primary thread handle returned by
        // `CreateProcessAsUserW`; the child is still suspended.
        if unsafe { ResumeThread(thread as HANDLE) } == u32::MAX {
            return Err(Win32Error::last(
                "ResumeThread",
                format!("pid {}", self.pid),
            ));
        }
        if let Some(thread) = self.thread.take() {
            // SAFETY: this value owns the child's original thread handle.
            unsafe { CloseHandle(thread as HANDLE) };
        }
        Ok(())
    }

    /// Terminates a suspended or failed child without ever running it.
    pub fn terminate(&mut self) {
        if let Some(process) = self.process.take() {
            // SAFETY: the process handle is live and the child has not been
            // reaped; termination is the fail-closed cleanup path.
            unsafe { TerminateProcess(process as HANDLE, 1) };
            // SAFETY: this value took the process handle and closes it here.
            unsafe { CloseHandle(process as HANDLE) };
        }
    }

    /// Converts the resumed child into the async runtime's process and pipes.
    pub fn into_running(mut self) -> RunningShell {
        let stdout = take_file(&mut self.stdout);
        let stderr = take_file(&mut self.stderr);
        let process = self
            .process
            .take()
            .expect("a prepared child has a process handle");
        let wait = tokio::task::spawn_blocking(move || {
            let result = wait_for_exit_code(process);
            // SAFETY: this blocking closure is the sole owner of the process
            // handle after `into_running` transfers it here.
            unsafe { CloseHandle(process as HANDLE) };
            result.map(ExitStatus::from_raw)
        });
        let wait = Box::pin(async move {
            wait.await
                .map_err(|error| std::io::Error::other(error.to_string()))?
        });
        RunningShell {
            pid: Some(self.pid),
            stdout,
            stderr,
            wait,
        }
    }

    /// Converts the resumed child into a synchronous probe process.
    pub fn into_sync(mut self) -> SyncSandboxProcess {
        SyncSandboxProcess {
            process: self
                .process
                .take()
                .expect("a prepared child has a process handle"),
            stdout: take_std_file(&mut self.stdout),
            stderr: take_std_file(&mut self.stderr),
            job: self.job.clone(),
            waited: false,
        }
    }

    /// Converts the resumed child into a managed session: its output reads,
    /// its input writer, its exit future, and the Job that owns its tree.
    pub fn into_session_running(mut self) -> RunningSession {
        let stdout = take_file(&mut self.stdout);
        let stderr = take_file(&mut self.stderr);
        let stdin = take_std_file(&mut self.stdin);
        let job = self.job.clone();
        let process = self
            .process
            .take()
            .expect("a prepared child has a process handle");
        let wait = tokio::task::spawn_blocking(move || {
            let result = wait_for_exit_code(process);
            // SAFETY: this blocking closure is the sole owner of the process
            // handle after the session takes it here.
            unsafe { CloseHandle(process as HANDLE) };
            result.map(ExitStatus::from_raw)
        });
        let wait = Box::pin(async move {
            wait.await
                .map_err(|error| std::io::Error::other(error.to_string()))?
        });
        RunningSession {
            pid: self.pid,
            stdin,
            stdout,
            stderr,
            wait,
            job,
        }
    }
}

impl Drop for PreparedSandboxProcess {
    fn drop(&mut self) {
        if let Some(process) = self.process.take() {
            // SAFETY: the process handle has not been transferred to a wait
            // owner, so ending it is the fail-closed cleanup for every exit.
            unsafe { TerminateProcess(process as HANDLE, 1) };
            // SAFETY: this destructor took the process handle and closes it.
            unsafe { CloseHandle(process as HANDLE) };
        }
        for handle in [
            self.process.take(),
            self.thread.take(),
            self.stdout.take(),
            self.stderr.take(),
            self.stdin.take(),
        ]
        .into_iter()
        .flatten()
        {
            // SAFETY: each remaining handle is owned by this value and is not
            // used after this cleanup.
            unsafe { CloseHandle(handle as HANDLE) };
        }
    }
}

/// A resumed probe child with synchronous pipe readers.
pub struct SyncSandboxProcess {
    process: usize,
    stdout: Option<std::fs::File>,
    stderr: Option<std::fs::File>,
    job: JobObject,
    waited: bool,
}

impl SyncSandboxProcess {
    /// Drains the small probe output and waits for the direct child.
    pub fn wait(mut self) -> Result<Capture, Win32Error> {
        use std::io::Read as _;

        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        if let Some(reader) = self.stdout.as_mut() {
            reader
                .read_to_end(&mut stdout)
                .map_err(|error| Win32Error::new("ReadFile", 0, error.to_string()))?;
        }
        if let Some(reader) = self.stderr.as_mut() {
            reader
                .read_to_end(&mut stderr)
                .map_err(|error| Win32Error::new("ReadFile", 0, error.to_string()))?;
        }
        let code = wait_for_exit_code(self.process)
            .map_err(|error| Win32Error::new("WaitForSingleObject", 0, error.to_string()))?;
        self.waited = true;
        self.job.close();
        Ok(Capture {
            status: ExitStatus::from_raw(code),
            stdout,
            stderr,
        })
    }
}

impl Drop for SyncSandboxProcess {
    fn drop(&mut self) {
        if !self.waited {
            // SAFETY: the process handle is live until this drop and termination
            // is the fail-closed cleanup for an unfinished probe.
            unsafe { TerminateProcess(self.process as HANDLE, 1) };
            self.job.close();
        }
        // SAFETY: this value owns the raw process handle exactly once.
        unsafe { CloseHandle(self.process as HANDLE) };
    }
}

fn wait_for_exit_code(process: usize) -> std::io::Result<u32> {
    // The caller retains ownership of `process`; this helper only waits and
    // reads the exit code so both the async and synchronous owners close once.
    let waited = unsafe { WaitForSingleObject(process as HANDLE, INFINITE) };
    if waited != WAIT_OBJECT_0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut code = 0_u32;
    // SAFETY: the process handle is live and `code` is a valid out-pointer.
    if unsafe { GetExitCodeProcess(process as HANDLE, &mut code) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(code)
}

fn take_file(handle: &mut Option<usize>) -> Option<super::process::BoxedRead> {
    let handle = handle.take()?;
    // SAFETY: `from_raw_handle` takes ownership of the live anonymous-pipe read
    // handle; the option was cleared so Drop cannot close it again.
    let file = unsafe { std::fs::File::from_raw_handle(handle as RawHandle) };
    Some(Box::pin(tokio::fs::File::from_std(file)))
}

fn take_std_file(handle: &mut Option<usize>) -> Option<std::fs::File> {
    let handle = handle.take()?;
    // SAFETY: `from_raw_handle` takes ownership of the live anonymous-pipe read
    // handle; the option was cleared so Drop cannot close it again.
    Some(unsafe { std::fs::File::from_raw_handle(handle as RawHandle) })
}

fn create_pipe() -> Result<(HANDLE, HANDLE), Win32Error> {
    let mut read = std::ptr::null_mut();
    let mut write = std::ptr::null_mut();
    // SAFETY: both out-pointers are valid and receive owned pipe handles.
    if unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) } == 0 {
        return Err(Win32Error::last("CreatePipe", "anonymous stdio pipe"));
    }
    Ok((read, write))
}

/// An extended-startup attribute list that limits inheritance to three pipes.
struct ProcThreadAttributeList {
    _memory: Vec<usize>,
    raw: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl ProcThreadAttributeList {
    fn new(handles: &[HANDLE]) -> Result<Self, Win32Error> {
        let mut size = 0_usize;
        // SAFETY: the size query writes only `size`; a null list is the
        // documented query form and is expected to report insufficient space.
        unsafe {
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
        }
        if size == 0 {
            return Err(Win32Error::last(
                "InitializeProcThreadAttributeList",
                "handle-list size",
            ));
        }
        let mut memory = vec![0_usize; byte_words(size)];
        let raw = memory.as_mut_ptr().cast();
        // SAFETY: the aligned allocation has `size` bytes and `raw` points to
        // it for the lifetime of this value.
        if unsafe { InitializeProcThreadAttributeList(raw, 1, 0, &mut size) } == 0 {
            return Err(Win32Error::last(
                "InitializeProcThreadAttributeList",
                "handle list",
            ));
        }
        let list = Self {
            _memory: memory,
            raw,
        };
        // SAFETY: the list is initialized and `handles` stays alive for the
        // call; Windows copies the handle array into the attribute list.
        if unsafe {
            UpdateProcThreadAttribute(
                raw,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                std::mem::size_of_val(handles),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        } == 0
        {
            return Err(Win32Error::last(
                "UpdateProcThreadAttribute",
                "PROC_THREAD_ATTRIBUTE_HANDLE_LIST",
            ));
        }
        Ok(list)
    }
}

impl Drop for ProcThreadAttributeList {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: this value initialized the attribute list and no caller
            // uses it after this drop.
            unsafe { DeleteProcThreadAttributeList(self.raw) };
        }
    }
}

fn command_line(program: &str, arguments: &[String]) -> String {
    let mut line = String::new();
    append_argument(&mut line, program);
    for argument in arguments {
        line.push(' ');
        append_argument(&mut line, argument);
    }
    line
}

fn append_argument(line: &mut String, argument: &str) {
    let quoted = argument.is_empty()
        || argument
            .chars()
            .any(|character| matches!(character, ' ' | '\t' | '\r' | '\n' | '"'));
    if quoted {
        line.push('"');
    }
    let mut backslashes = 0_usize;
    for character in argument.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                line.push_str(&"\\".repeat(backslashes * 2 + 1));
                line.push('"');
                backslashes = 0;
            }
            _ => {
                line.push_str(&"\\".repeat(backslashes));
                line.push(character);
                backslashes = 0;
            }
        }
    }
    if quoted {
        line.push_str(&"\\".repeat(backslashes * 2));
        line.push('"');
    } else {
        line.push_str(&"\\".repeat(backslashes));
    }
}

fn encode_environment(environment: &[(std::ffi::OsString, std::ffi::OsString)]) -> Vec<u16> {
    let mut entries = environment
        .iter()
        .map(|(key, value)| {
            (
                key.to_string_lossy().to_uppercase(),
                key.to_os_string(),
                value.clone(),
            )
        })
        .collect::<Vec<_>>();
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    let mut block = Vec::new();
    for (_, key, value) in entries {
        block.extend(key.encode_wide());
        block.push('=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_preexisting_toolchain_file_is_readable() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("bot");
        let temporary = base.path().join("tmp");
        let toolchain = base.path().join("toolchain");
        std::fs::create_dir_all(toolchain.join("bin")).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&temporary).unwrap();
        let file = toolchain.join("bin/tool.txt");
        std::fs::write(&file, "toolchain").unwrap();

        // The toolchain root and its `bin` directory already existed before
        // the fence; the read-restricted token must still read the file.
        let sandbox = WindowsSandbox::new_with(
            &root,
            &temporary,
            Vec::new(),
            &[],
            std::slice::from_ref(&toolchain),
            &[],
        )
        .unwrap();
        let capture = sandbox.capture(&read_probe_script(&file)).unwrap();
        assert!(capture.status.success(), "{capture:?}");
        assert_eq!(capture.stdout, b"toolchain");
    }
}
