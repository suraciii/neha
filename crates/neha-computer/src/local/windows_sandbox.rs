//! Windows write fence for the managed Local Computer runtime.
//!
//! The fence follows the DSH Windows ACL sandbox: a `WRITE_RESTRICTED` token
//! whose restricting SIDs are the logon SID, Everyone, and one deterministic
//! capability SID per writable root. Each root receives the capability ACE, an
//! ambient-delete deny, and a Low no-write-up label in one security-descriptor
//! write. The token is lowered to Low and its default DACL names the capability
//! SID so anonymous pipes and other objects it creates pass the second access
//! check.
//!
//! Process creation stays in the daemon. `CreateProcessAsUserW` starts the
//! child suspended with anonymous pipes; the caller assigns the shared Job and
//! publishes cancellation before this module resumes it. Every failure kills
//! the suspended child and returns, never falling back to a bare process.

use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::os::windows::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Mutex;

use sha2::{Digest, Sha256};
use tokio::process::Command;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL, LocalFree,
    SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSidToSidW, DENY_ACCESS, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW,
    NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID,
    TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    ACL, ACL_REVISION, AddMandatoryAce, CONTAINER_INHERIT_ACE, CopySid, CreateRestrictedToken,
    CreateWellKnownSid, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE, EqualSid, GetLengthSid,
    GetTokenInformation, InitializeAcl, LABEL_SECURITY_INFORMATION, SECURITY_MAX_SID_SIZE,
    SID_AND_ATTRIBUTES, SUB_CONTAINERS_AND_OBJECTS_INHERIT, SetTokenInformation,
    TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_GROUPS,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenDefaultDacl, TokenGroups, TokenIntegrityLevel,
    WRITE_RESTRICTED, WinLowLabelSid, WinMediumLabelSid, WinWorldSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ALL_ACCESS, FILE_DELETE_CHILD, GetFinalPathNameByHandleW,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::SystemServices::{
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, SE_GROUP_INTEGRITY, SE_GROUP_LOGON_ID,
    SYSTEM_MANDATORY_LABEL_ACE_TYPE, SYSTEM_MANDATORY_LABEL_NO_READ_UP,
    SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, GetCurrentProcess,
    GetExitCodeProcess, INFINITE, OpenProcessToken, PROCESS_INFORMATION, STARTF_USESHOWWINDOW,
    STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};

use super::process::RunningShell;
use crate::win32::{JobObject, Win32Error, last_error_code};

/// `GENERIC_WRITE | DELETE | FILE_DELETE_CHILD`, without `WRITE_DAC` or
/// `WRITE_OWNER`. The confined child cannot rewrite the capability ACL.
const WRITE_GRANT: u32 = 0x0011_0156;
const SW_HIDE: u16 = 0;
/// One serialized ACL read-merge-write sequence inside this daemon.
static ACL_LOCK: Mutex<()> = Mutex::new(());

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
}

impl WindowsSandbox {
    /// Applies the write roots and hidden labels, then creates the token.
    ///
    /// Write-root failures roll back every descriptor this call changed, in
    /// reverse order. Hidden-label failures are reported without disabling the
    /// write fence; the caller probes and documents the effective read boundary.
    pub fn new(root: &Path, temporary: &Path, hidden: &[PathBuf]) -> Result<Self, Win32Error> {
        let _guard = ACL_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let root = canonical_path(root)?;
        let temporary = canonical_path(temporary)?;
        let root_sid = parse_sid(&workspace_write_sid(&root))?;
        let temporary_sid = parse_sid(&temp_write_sid(&temporary))?;
        let low = well_known_sid(WinLowLabelSid)?;
        let world = well_known_sid(WinWorldSid)?;
        let mut rollback = Vec::new();
        let mut warnings = Vec::new();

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
        for path in hidden {
            match apply_hidden_label(path) {
                Ok(Some(snapshot)) => rollback.push(snapshot),
                Ok(None) => {}
                Err(error) => warnings.push(format!("read hiding is unavailable: {error}")),
            }
        }

        match RestrictedToken::new(&root_sid, &temporary_sid, &low, &world) {
            Ok(token) => Ok(Self {
                token,
                warnings,
                root,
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
        let environment = std_command
            .get_envs()
            .filter_map(|(key, value)| {
                value.map(|value| (key.to_os_string(), value.to_os_string()))
            })
            .collect::<Vec<_>>();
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
    let sandbox = WindowsSandbox::new(root, temporary, hidden)?;
    let inside = root.join(format!(".neha-fence-probe-{}", std::process::id()));
    let inside_result = sandbox.capture(
        "cmd.exe",
        &[
            "/d".to_owned(),
            "/c".to_owned(),
            write_probe_command(&inside),
        ],
    )?;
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
    let outside_write = sandbox.capture(
        "cmd.exe",
        &[
            "/d".to_owned(),
            "/c".to_owned(),
            write_probe_command(&outside_write_file),
        ],
    )?;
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
    let outside_delete = sandbox.capture(
        "cmd.exe",
        &[
            "/d".to_owned(),
            "/c".to_owned(),
            format!("del \"{}\"", outside_delete_file.display()),
        ],
    )?;
    if outside_delete.status.success() || !outside_delete_file.is_file() {
        return Err(Win32Error::new(
            "probe_sandbox",
            0,
            "the restricted token deleted outside its workspace",
        ));
    }

    let mut read_hidden = true;
    let mut warnings = sandbox.warnings().to_vec();
    for directory in hidden {
        let marker = tempfile::Builder::new()
            .prefix("neha-read-probe-")
            .tempfile_in(directory)
            .map_err(|error| {
                Win32Error::new(
                    "probe_sandbox",
                    0,
                    format!("{}: {error}", directory.display()),
                )
            })?;
        marker
            .as_file()
            .set_len(7)
            .map_err(|error| Win32Error::new("probe_sandbox", 0, error.to_string()))?;
        let marker = marker.into_temp_path();
        let read = sandbox.capture(
            "cmd.exe",
            &[
                "/d".to_owned(),
                "/c".to_owned(),
                format!("type \"{}\"", marker.display()),
            ],
        )?;
        if read.status.success() || !read.stdout.is_empty() {
            read_hidden = false;
            warnings.push(format!(
                "the Low-integrity shell can still read {}",
                directory.display()
            ));
        }
    }
    Ok(ProbeReport {
        read_hidden,
        warnings,
    })
}

/// Fault-injects an invalid restricting SID for the integration suite.
#[cfg(feature = "test-support")]
pub fn token_failure_is_fatal() -> bool {
    let invalid_owned = parse_sid("S-1-4-1-1").expect("a valid SID for fault injection");
    // SAFETY: the allocation has exactly the SID length Windows returned and
    // remains owned by `invalid_owned`; zeroing that range makes it invalid.
    let invalid_length = unsafe { GetLengthSid(invalid_owned.as_ptr()) };
    unsafe {
        std::ptr::write_bytes(invalid_owned.0.cast::<u8>(), 0, invalid_length as usize);
    }
    let invalid = SidBuffer(vec![0_usize; byte_words(SECURITY_MAX_SID_SIZE as usize)]);
    RestrictedToken::new(&invalid_owned, &invalid_owned, &invalid, &invalid).is_err()
}

fn write_probe_command(path: &Path) -> String {
    format!("echo probe>\"{}\"", path.display())
}

impl WindowsSandbox {
    fn capture(&self, program: &str, arguments: &[String]) -> Result<Capture, Win32Error> {
        let mut command = Command::new(program);
        command
            .args(arguments)
            .current_dir(&self.root)
            .env_clear()
            .env(
                "SystemRoot",
                std::env::var_os("SystemRoot").unwrap_or_default(),
            )
            .env("COMSPEC", std::env::var_os("COMSPEC").unwrap_or_default())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default());
        let mut prepared = self.spawn(&command)?;
        prepared.resume()?;
        prepared.into_sync().wait()
    }
}

/// One captured probe process.
pub struct Capture {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

struct RestrictedToken(usize);

impl RestrictedToken {
    fn new(
        root_sid: &OwnedSid,
        temporary_sid: &OwnedSid,
        low: &SidBuffer,
        world: &SidBuffer,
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
            let restricting = [
                SID_AND_ATTRIBUTES {
                    Sid: logon.as_ptr(),
                    Attributes: 0,
                },
                SID_AND_ATTRIBUTES {
                    Sid: world.as_ptr(),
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
            // SAFETY: `current` is the live daemon token, every restricting SID
            // points to a live SID allocation for the call, and `restricted`
            // receives the new owned token handle.
            if unsafe {
                CreateRestrictedToken(
                    current,
                    DISABLE_MAX_PRIVILEGE | WRITE_RESTRICTED,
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
            let token = Self(restricted as usize);
            set_integrity_level(&token, low)?;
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
            .add(8)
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
    // SAFETY: `merged` is the LocalAlloc allocation returned by
    // `SetEntriesInAclW` and is no longer referenced after the copy above.
    unsafe { LocalFree(merged.cast()) };
    if applied == 0 {
        return Err(Win32Error::last("SetTokenInformation", "TokenDefaultDacl"));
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
    dacl: *mut ACL,
    sacl: *mut ACL,
    descriptor: HLOCAL,
}

impl Drop for SecuritySnapshot {
    fn drop(&mut self) {
        if !self.descriptor.is_null() {
            // SAFETY: `GetNamedSecurityInfoW` allocated the descriptor and the
            // ACL pointers inside it are not freed separately.
            unsafe { LocalFree(self.descriptor) };
        }
    }
}

impl SecuritySnapshot {
    fn restore(&self) -> Result<(), Win32Error> {
        let path = wide(&self.path.to_string_lossy());
        // SAFETY: the path is terminated and both ACL pointers belong to the
        // live descriptor allocation; Windows copies them before returning.
        let result = unsafe {
            SetNamedSecurityInfoW(
                path.as_ptr(),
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
                "SetNamedSecurityInfoW",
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

fn read_security(path: &Path) -> Result<SecuritySnapshot, Win32Error> {
    let wide = wide(&path.to_string_lossy());
    let mut owner = std::ptr::null_mut();
    let mut group = std::ptr::null_mut();
    let mut dacl = std::ptr::null_mut();
    let mut sacl = std::ptr::null_mut();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: every out-pointer is valid for the call and the returned
    // descriptor owns the DACL/SACL pointers until the snapshot is dropped.
    let result = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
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
            "GetNamedSecurityInfoW",
            result,
            path.display().to_string(),
        ));
    }
    if descriptor.is_null() {
        return Err(Win32Error::new(
            "GetNamedSecurityInfoW",
            0,
            format!("{} returned no security descriptor", path.display()),
        ));
    }
    Ok(SecuritySnapshot {
        path: path.to_path_buf(),
        dacl,
        sacl,
        descriptor: descriptor.cast(),
    })
}

fn apply_write_root(
    path: &Path,
    sid: &OwnedSid,
    low: &SidBuffer,
    world: &SidBuffer,
) -> Result<Option<SecuritySnapshot>, Win32Error> {
    let snapshot = read_security(path)?;
    if !snapshot.dacl.is_null()
        && !snapshot.sacl.is_null()
        && has_exact_entry(
            snapshot.dacl,
            ACCESS_ALLOWED_ACE_TYPE,
            SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            WRITE_GRANT,
            sid.as_ptr(),
        )
        && has_exact_entry(
            snapshot.dacl,
            ACCESS_DENIED_ACE_TYPE,
            CONTAINER_INHERIT_ACE,
            FILE_DELETE_CHILD,
            world.as_ptr(),
        )
        && has_exact_entry(
            snapshot.sacl,
            SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            low.as_ptr(),
        )
    {
        return Ok(None);
    }
    let entries = [
        explicit_access(
            world.as_ptr(),
            DENY_ACCESS,
            FILE_DELETE_CHILD,
            CONTAINER_INHERIT_ACE,
        ),
        explicit_access(
            sid.as_ptr(),
            GRANT_ACCESS,
            WRITE_GRANT,
            SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        ),
    ];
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
    let label = build_label_acl(low, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP)?;
    let path_wide = wide(&path.to_string_lossy());
    // SAFETY: the path is terminated, and both ACLs stay live until Windows
    // copies them. This is the one DACL|LABEL apply for the root.
    let applied = unsafe {
        SetNamedSecurityInfoW(
            path_wide.as_ptr(),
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
            "SetNamedSecurityInfoW",
            applied,
            path.display().to_string(),
        ));
    }
    Ok(Some(snapshot))
}

fn apply_hidden_label(path: &Path) -> Result<Option<SecuritySnapshot>, Win32Error> {
    let path = canonical_path(path)?;
    let snapshot = read_security(&path)?;
    let medium = well_known_sid(WinMediumLabelSid)?;
    if has_exact_entry(
        snapshot.sacl,
        SYSTEM_MANDATORY_LABEL_ACE_TYPE,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        SYSTEM_MANDATORY_LABEL_NO_READ_UP,
        medium.as_ptr(),
    ) {
        return Ok(None);
    }
    let label = build_label_acl(&medium, SYSTEM_MANDATORY_LABEL_NO_READ_UP)?;
    let path_wide = wide(&path.to_string_lossy());
    // SAFETY: the path and label are live for the call; Windows copies the ACL.
    let applied = unsafe {
        SetNamedSecurityInfoW(
            path_wide.as_ptr(),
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
            "SetNamedSecurityInfoW",
            applied,
            format!("read label for {}", path.display()),
        ));
    }
    Ok(Some(snapshot))
}

fn build_label_acl(sid: &SidBuffer, policy: u32) -> Result<Vec<usize>, Win32Error> {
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
            SUB_CONTAINERS_AND_OBJECTS_INHERIT,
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

fn canonical_path(path: &Path) -> Result<PathBuf, Win32Error> {
    let file = std::fs::File::open(path)
        .map_err(|error| Win32Error::new("CreateFileW", 0, error.to_string()))?;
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
    let mut canonical = String::from_utf16(&buffer[..length as usize])
        .map_err(|_| Win32Error::new("GetFinalPathNameByHandleW", 0, "path is not UTF-16"))?;
    if let Some(stripped) = canonical.strip_prefix("\\\\?\\") {
        canonical = stripped.to_owned();
    } else if let Some(unc) = canonical.strip_prefix("\\\\?\\UNC\\") {
        canonical = format!("\\\\{unc}");
    }
    Ok(PathBuf::from(canonical))
}

/// A suspended child already assigned to its kill-on-close Job.
pub struct PreparedSandboxProcess {
    pid: u32,
    job: JobObject,
    process: Option<usize>,
    thread: Option<usize>,
    stdout: Option<usize>,
    stderr: Option<usize>,
    resumed: bool,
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
        let program_wide = wide(program);
        let mut command_line = wide(&command_line(program, arguments));
        let environment = encode_environment(environment);
        let cwd_wide = wide(&cwd.to_string_lossy());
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
        let startup = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW,
            wShowWindow: SW_HIDE,
            hStdInput: stdin_read,
            hStdOutput: stdout_write,
            hStdError: stderr_write,
            ..Default::default()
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
                CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                environment.as_ptr().cast(),
                cwd_wide.as_ptr(),
                &startup,
                &mut information,
            )
        };
        let create_error = if created == 0 {
            last_error_code()
        } else {
            ERROR_SUCCESS
        };
        // The parent never speaks through stdin and must not keep the child's
        // stdout/stderr writers open after the spawn.
        // SAFETY: these are the parent copies of the six pipe ends; the child
        // inherited the three ends marked above.
        unsafe {
            CloseHandle(stdin_read);
            CloseHandle(stdin_write);
            CloseHandle(stdout_write);
            CloseHandle(stderr_write);
        }
        if created == 0 {
            // SAFETY: the two remaining read handles are owned by this call.
            unsafe {
                CloseHandle(stdout_read);
                CloseHandle(stderr_read);
            }
            return Err(Win32Error::new(
                "CreateProcessAsUserW",
                create_error,
                format!("{program} in {}", cwd.to_string_lossy()),
            ));
        }
        Ok(Self {
            pid: information.dwProcessId,
            job,
            process: (!information.hProcess.is_null()).then_some(information.hProcess as usize),
            thread: (!information.hThread.is_null()).then_some(information.hThread as usize),
            stdout: (!stdout_read.is_null()).then_some(stdout_read as usize),
            stderr: (!stderr_read.is_null()).then_some(stderr_read as usize),
            resumed: false,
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
        if !JobObject::resume_suspended_child(self.pid) {
            return Err(Win32Error::last(
                "ResumeThread",
                format!("pid {}", self.pid),
            ));
        }
        self.resumed = true;
        if let Some(thread) = self.thread.take() {
            // SAFETY: this value owns the child's original thread handle.
            unsafe { CloseHandle(thread as HANDLE) };
        }
        Ok(())
    }

    /// Terminates a suspended or failed child without ever running it.
    pub fn terminate(&mut self) {
        if let Some(process) = self.process {
            // SAFETY: the process handle is live and the child has not been
            // reaped; termination is the fail-closed cleanup path.
            unsafe { TerminateProcess(process as HANDLE, 1) };
        }
        self.resumed = true;
    }

    /// Converts the resumed child into the async runtime's process and pipes.
    pub fn into_running(mut self) -> RunningShell {
        let stdout = take_file(&mut self.stdout);
        let stderr = take_file(&mut self.stderr);
        let process = self
            .process
            .take()
            .expect("a prepared child has a process handle");
        let wait = tokio::task::spawn_blocking(move || wait_for_exit_code(process));
        let wait = Box::pin(async move {
            let code = wait
                .await
                .map_err(|error| std::io::Error::other(error.to_string()))??;
            Ok(ExitStatus::from_raw(code))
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
}

impl Drop for PreparedSandboxProcess {
    fn drop(&mut self) {
        if !self.resumed {
            self.terminate();
        }
        for handle in [
            self.process.take(),
            self.thread.take(),
            self.stdout.take(),
            self.stderr.take(),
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
    // SAFETY: the caller transfers one live process handle to this blocking
    // wait; no other path closes it until the wait returns.
    let waited = unsafe { WaitForSingleObject(process as HANDLE, INFINITE) };
    if waited != WAIT_OBJECT_0 {
        let error = std::io::Error::last_os_error();
        // SAFETY: the blocking wait failed and this closure still owns the
        // process handle; close it before returning the error.
        unsafe { CloseHandle(process as HANDLE) };
        return Err(error);
    }
    let mut code = 0_u32;
    // SAFETY: the process handle is live and `code` is a valid out-pointer.
    if unsafe { GetExitCodeProcess(process as HANDLE, &mut code) } == 0 {
        let error = std::io::Error::last_os_error();
        // SAFETY: the query failed and this closure still owns the handle.
        unsafe { CloseHandle(process as HANDLE) };
        return Err(error);
    }
    // SAFETY: the blocking wait has finished and this closure owns the handle.
    unsafe { CloseHandle(process as HANDLE) };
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
