//! Standing owner grants and command-scoped directory ACLs.

use std::collections::HashMap;
use std::fs::File;
use std::os::windows::io::OwnedHandle;
use std::sync::LazyLock;

use super::super::{fs::path_within, windows_fs};
use super::*;
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, DeleteAce, GetAce, PSID, WinAuthenticatedUserSid,
};

pub(in crate::local) struct ExtraRoot {
    pub(in crate::local) path: PathBuf,
    pub(in crate::local) file: File,
    pub(in crate::local) standing: bool,
}

pub(super) struct SelectedRoot {
    pub(super) opened: OpenedPath,
    pub(super) sid_text: String,
    pub(super) sid: OwnedSid,
    pub(super) once: bool,
}

fn io_error(error: std::io::Error) -> Win32Error {
    Win32Error::new(
        "grant directory",
        error.raw_os_error().unwrap_or(0) as u32,
        error.to_string(),
    )
}

fn grant_sid(bot_folder: &Path, path: &Path, command: Option<&Path>) -> String {
    let mut hash = Sha256::new();
    hash.update(
        bot_folder
            .file_name()
            .unwrap_or_default()
            .as_encoded_bytes(),
    );
    hash.update(b"\0");
    hash.update(path.to_string_lossy().to_ascii_lowercase().as_bytes());
    if let Some(command) = command {
        hash.update(b"\0");
        hash.update(command.as_os_str().as_encoded_bytes());
    }
    sid_from_digest(
        &hash.finalize(),
        Some(if command.is_some() { 3 } else { 2 }),
    )
}

pub(super) fn select_roots(
    mut roots: Vec<ExtraRoot>,
    bot_folder: &Path,
    temporary: &Path,
    ambient: &Ambient,
) -> Result<Vec<SelectedRoot>, Win32Error> {
    // Standing roots come first: a one-off outer cwd must not suppress a
    // standing inner grant. Within each group try ancestors before children.
    roots.sort_by(|a, b| (!a.standing, &a.path).cmp(&(!b.standing, &b.path)));
    let mut selected: Vec<SelectedRoot> = Vec::new();
    for root in roots {
        if root.path.parent().is_none() {
            return Err(Win32Error::new(
                "grant directory",
                0,
                "a write root cannot be a volume root",
            ));
        }
        if selected
            .iter()
            .any(|outer| path_within(&root.path, &outer.opened.path))
        {
            continue;
        }
        if windows_fs::opened_path(&root.file).map_err(io_error)? != root.path {
            return Err(Win32Error::new(
                "grant directory",
                0,
                "the opened directory moved",
            ));
        }
        let preflight = |file: &File, path: &Path| {
            read_security_at(file, path)
                .and_then(|snapshot| ambient.check(&snapshot))
                .map_err(|e| crate::local::RuntimeError::Access(e.to_string()))
        };
        if let Err(error) = windows_fs::scan_tree(&root.file, &root.path, Some(&preflight)) {
            if let crate::local::RuntimeError::Access(message) = error {
                return Err(Win32Error::new("grant DACL", 0, message));
            }
            tracing::warn!(target: "neha::computer", event = "computer.fence.skip_root", %error);
            continue;
        }
        let sid_text = grant_sid(
            bot_folder,
            &root.path,
            (!root.standing).then_some(temporary),
        );
        selected.push(SelectedRoot {
            sid: parse_sid(&sid_text)?,
            sid_text,
            opened: OpenedPath {
                path: root.path,
                file: windows_fs::reopen_security(&root.file).map_err(io_error)?,
            },
            once: !root.standing,
        });
    }
    Ok(selected)
}

fn ace_at(acl: *const ACL, index: u32) -> Result<*const ACE_HEADER, Win32Error> {
    let mut ace = std::ptr::null_mut();
    // SAFETY: the caller holds the Windows security descriptor for this ACL.
    if unsafe { GetAce(acl, index, &mut ace) } == 0 {
        return Err(Win32Error::last("GetAce", "grant DACL"));
    }
    Ok(ace.cast())
}

pub(super) struct Ambient([SidBuffer; 3]);

impl Ambient {
    pub(super) fn new() -> Result<Self, Win32Error> {
        let mut current = std::ptr::null_mut();
        // SAFETY: the out-pointer receives an owned handle on success.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut current) } == 0 {
            return Err(Win32Error::last("OpenProcessToken", "grant DACL"));
        }
        // SAFETY: OpenProcessToken just returned an owned handle.
        let token = unsafe { OwnedHandle::from_raw_handle(current) };
        Ok(Self([
            well_known_sid(WinWorldSid)?,
            find_logon_sid(token.as_raw_handle())?,
            well_known_sid(WinAuthenticatedUserSid)?,
        ]))
    }

    pub(super) fn check(&self, snapshot: &SecuritySnapshot) -> Result<(), Win32Error> {
        let refuse = || {
            Win32Error::new(
                "grant DACL",
                0,
                format!(
                    "{} allows ambient writes or has an unsupported allow ACE",
                    snapshot.path.display()
                ),
            )
        };
        if snapshot.dacl.is_null() {
            return Err(refuse());
        }
        // SAFETY: snapshot owns the non-null descriptor returned by Windows.
        for index in 0..u32::from(unsafe { (*snapshot.dacl).AceCount }) {
            let ace = ace_at(snapshot.dacl, index)?;
            // SAFETY: GetAce points into the live, OS-validated DACL.
            match u32::from(unsafe { (*ace).AceType }) {
                ACCESS_ALLOWED_ACE_TYPE => {
                    // SAFETY: an ACCESS_ALLOWED_ACE contains a mask and inline SID.
                    let entry = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
                    let sid = std::ptr::addr_of!(entry.SidStart).cast_mut().cast();
                    // Exclude SYNCHRONIZE, which is present on ordinary read ACEs.
                    const MUTATE: u32 = 0x000d_0156 | 0x4000_0000 | 0x1000_0000;
                    if entry.Mask & MUTATE != 0
                        && self.0.iter().any(|broad| {
                            // SAFETY: both SIDs remain live during the comparison.
                            unsafe { EqualSid(sid, broad.as_ptr()) != 0 }
                        })
                    {
                        return Err(refuse());
                    }
                }
                ACCESS_DENIED_ACE_TYPE => {}
                _ => return Err(refuse()),
            }
        }
        Ok(())
    }
}

/// Edits the current DACL, preserving unrelated ACEs added during the command.
fn remove_entry(
    acl: *mut ACL,
    kind: u32,
    sid: PSID,
    mask: u32,
    flags: u32,
) -> Result<bool, Win32Error> {
    if acl.is_null() {
        return Ok(false);
    }
    let mut removed = false;
    // SAFETY: this ACL belongs to the caller's exclusive descriptor copy.
    for index in (0..u32::from(unsafe { (*acl).AceCount })).rev() {
        let ace = ace_at(acl, index)?;
        // SAFETY: GetAce returned a valid ACE header.
        let header = unsafe { &*ace };
        if u32::from(header.AceType) != kind || u32::from(header.AceFlags) != flags {
            continue;
        }
        // SAFETY: allow and deny ACEs have identical mask and inline SID layout.
        let entry = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
        let found = std::ptr::addr_of!(entry.SidStart).cast_mut().cast();
        // SAFETY: both SID allocations remain live.
        if entry.Mask == mask && unsafe { EqualSid(found, sid) } != 0 {
            // SAFETY: the caller owns the copy and index still names this ACE.
            if unsafe { DeleteAce(acl, index) } == 0 {
                return Err(Win32Error::last("DeleteAce", "grant DACL"));
            }
            removed = true;
        }
    }
    Ok(removed)
}

fn remove_capability(
    current: &SecuritySnapshot,
    sid: &OwnedSid,
    inherit: u32,
) -> Result<bool, Win32Error> {
    // A fence written before the token restricted reads granted writes only;
    // revoking a grant removes either spelling of the capability ACE.
    let mut removed = remove_entry(
        current.dacl,
        ACCESS_ALLOWED_ACE_TYPE,
        sid.as_ptr(),
        READ_WRITE_GRANT,
        inherit,
    )?;
    removed |= remove_entry(
        current.dacl,
        ACCESS_ALLOWED_ACE_TYPE,
        sid.as_ptr(),
        WRITE_GRANT,
        inherit,
    )?;
    Ok(removed)
}

fn write_security(current: &SecuritySnapshot, label: Option<*mut ACL>) -> Result<(), Win32Error> {
    // SAFETY: the handle, current DACL and optional original label belong to
    // live snapshots of the same object. SetSecurityInfo copies them.
    let status = unsafe {
        SetSecurityInfo(
            current.file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION
                | if label.is_some() {
                    LABEL_SECURITY_INFORMATION
                } else {
                    0
                },
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            current.dacl,
            label.unwrap_or(std::ptr::null_mut()),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(Win32Error::new(
            "SetSecurityInfo",
            status,
            current.path.display().to_string(),
        ));
    }
    Ok(())
}

pub(super) struct CommandAccess {
    /// The objects this command changed, in the order the fence applied them.
    snapshots: Vec<SecuritySnapshot>,
    sid: String,
}

impl CommandAccess {
    pub(super) fn new(snapshots: Vec<SecuritySnapshot>, sid: String) -> Self {
        Self { snapshots, sid }
    }

    /// Restores every object this command changed, newest first.
    ///
    /// The set includes the entries a one-off root already held, not only the
    /// root: their capability ACE and Low label are command-scoped too.
    pub(super) fn restore(self) -> Result<(), Win32Error> {
        let mut outcome = Ok(());
        for original in self.snapshots.into_iter().rev() {
            if let Err(error) = restore_one(original, &self.sid) {
                if outcome.is_ok() {
                    outcome = Err(error);
                }
            }
        }
        outcome
    }
}

fn restore_one(original: SecuritySnapshot, sid: &str) -> Result<(), Win32Error> {
    let directory = original.directory;
    let opened = OpenedPath {
        path: original.path.clone(),
        file: original.file.try_clone().map_err(io_error)?,
    };
    let current = read_security(&opened)?;
    remove_capability(
        &current,
        &parse_sid(sid)?,
        if directory {
            SUB_CONTAINERS_AND_OBJECTS_INHERIT
        } else {
            0
        },
    )?;
    if directory {
        let world = well_known_sid(WinWorldSid)?;
        if !has_exact_entry(
            original.dacl,
            ACCESS_DENIED_ACE_TYPE,
            CONTAINER_INHERIT_ACE,
            FILE_DELETE_CHILD,
            world.as_ptr(),
        ) {
            remove_entry(
                current.dacl,
                ACCESS_DENIED_ACE_TYPE,
                world.as_ptr(),
                FILE_DELETE_CHILD,
                CONTAINER_INHERIT_ACE,
            )?;
        }
    }
    write_security(&current, Some(original.sacl))
}

fn revoke_write_root(bot: &Path, recorded: &str, retained: &[PathBuf]) -> Result<(), Win32Error> {
    let (path, file) = windows_fs::open_write_root(recorded).map_err(io_error)?;
    // A long name and its 8.3 alias share one capability ACE. Revoking one
    // spelling must preserve the directory when another spelling remains.
    if retained.contains(&path) {
        return Ok(());
    }
    let sid = parse_sid(&grant_sid(bot, &path, None))?;
    let opened = OpenedPath {
        path,
        file: windows_fs::reopen_security(&file).map_err(io_error)?,
    };
    let current = read_security(&opened)?;
    if remove_capability(&current, &sid, SUB_CONTAINERS_AND_OBJECTS_INHERIT)? {
        write_security(&current, None)?;
    }
    Ok(())
}

/// Grants one standing read-only folder to this Workspace's capability SID.
///
/// A read-only grant is a persistent owner answer, so the folder keeps one
/// inheritable read ACE for the grant's own capability SID. The token's
/// restricting list names only the read grants the action's current list still
/// holds, so a revoked grant is unreadable by every token built afterwards.
pub(in crate::local) fn grant_read_root(root: &Path, folder: &Path) -> Result<(), String> {
    let sid = parse_sid(&super::read_grant_sid(root, folder)).map_err(|error| error.to_string())?;
    let opened = super::OpenedPath::open(folder).map_err(|error| error.to_string())?;
    let _guard = super::ACL_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    super::apply_read_root(&opened, &sid).map_err(|error| error.to_string())?;
    // An inheritable ACE reaches only future children; a grant can already
    // hold files, and the read-restricted token must read those too.
    super::fence_existing_read_children(&opened, &sid).map_err(|error| error.to_string())
}

/// Lets the fenced token read one private temporary file.
///
/// A script staged in the system temporary directory is created by the daemon,
/// so its inherited ACL grants the machine user but no SID the read-restricted
/// token carries. One read ACE for the Workspace's capability SID makes the
/// staged script readable and nothing else.
pub(in crate::local) fn grant_read_file(root: &Path, file: &Path) -> Result<(), String> {
    let sid = parse_sid(&super::workspace_write_sid(root)).map_err(|error| error.to_string())?;
    let opened = super::OpenedPath::open(file).map_err(|error| error.to_string())?;
    let _guard = super::ACL_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    // A file takes no inheritable ACE: the read capability covers exactly this
    // staged object, never a directory that would pass it to new children.
    super::apply_read_file(&opened, &sid).map_err(|error| error.to_string())
}

/// Removes the read capability of folders the owner revoked.
///
/// The table remembers the last authoritative read-only list, exactly as the
/// write-grant table does; a reconnect sends the complete list, and a folder
/// that left it loses its ACE.
pub(in crate::local) fn reconcile_read_grants(bot: &Path, current: &[String]) {
    static READS: LazyLock<Mutex<HashMap<PathBuf, Vec<String>>>> = LazyLock::new(Default::default);
    let _guard = ACL_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let mut table = READS.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(old) = table.get(bot) {
        let retained = current
            .iter()
            .filter_map(|name| windows_fs::open_write_root(name).ok().map(|(path, _)| path))
            .collect::<Vec<_>>();
        // Builds before the per-grant SID wrote a read ACE under the
        // Workspace's capability SID, which every token still carries for the
        // Bot folder. Revoking such a grant must remove that legacy ACE too,
        // or an upgraded install would keep reading the folder forever.
        let legacy = parse_sid(&super::workspace_write_sid(bot)).ok();
        for revoked in old
            .iter()
            .filter(|old| !current.iter().any(|new| new.eq_ignore_ascii_case(old)))
        {
            let Ok((path, file)) = windows_fs::open_write_root(revoked) else {
                continue;
            };
            if retained.contains(&path) {
                continue;
            }
            let Ok(sid) = parse_sid(&super::read_grant_sid(bot, &path)) else {
                continue;
            };
            let opened = super::OpenedPath {
                path,
                file: match windows_fs::reopen_security(&file) {
                    Ok(file) => file,
                    Err(error) => {
                        tracing::warn!(target: "neha::computer", event = "computer.fence.revoke_read", %error);
                        continue;
                    }
                },
            };
            let current_security = match super::read_security(&opened) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    tracing::warn!(target: "neha::computer", event = "computer.fence.revoke_read", %error);
                    continue;
                }
            };
            let removed = (|| -> Result<bool, Win32Error> {
                let mut removed = remove_read_capability(
                    &current_security,
                    &sid,
                    SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                )?;
                if let Some(legacy) = &legacy {
                    removed |= remove_read_capability(
                        &current_security,
                        legacy,
                        SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                    )?;
                }
                Ok(removed)
            })()
            .and_then(|removed| {
                if removed {
                    write_security(&current_security, None)?;
                }
                Ok(())
            });
            if let Err(error) = removed {
                tracing::warn!(target: "neha::computer", event = "computer.fence.revoke_read", %error);
            }
            // The grant fenced the entries that already existed, so revoking
            // it must take the same ACEs away from them.
            remove_read_tree(&opened, &sid);
            if let Some(legacy) = &legacy {
                remove_read_tree(&opened, legacy);
            }
        }
    }
    if current.is_empty() {
        table.remove(bot);
    } else {
        table.insert(bot.to_path_buf(), current.to_vec());
    }
}

/// Removes one read capability ACE from a snapshot's DACL copy.
fn remove_read_capability(
    snapshot: &super::SecuritySnapshot,
    sid: &OwnedSid,
    inherit: u32,
) -> Result<bool, Win32Error> {
    let mut removed = remove_entry(
        snapshot.dacl,
        ACCESS_ALLOWED_ACE_TYPE,
        sid.as_ptr(),
        super::READ_GRANT,
        inherit,
    )?;
    removed |= remove_entry(
        snapshot.dacl,
        ACCESS_ALLOWED_ACE_TYPE,
        sid.as_ptr(),
        super::READ_WRITE_GRANT,
        inherit,
    )?;
    Ok(removed)
}

/// Removes the read capability from the entries a revoked grant fenced.
///
/// Revocation is best-effort and bounded: a tree beyond the scan budget stops
/// the walk with a warning, because the owner cannot wait on an unbounded
/// directory here. The capability ACE the grant added to the root is already
/// gone, and a leftover child ACE only names a SID no new token carries.
fn remove_read_tree(opened: &super::OpenedPath, sid: &OwnedSid) {
    let mut budget = super::super::fs::MAX_SCAN_ENTRIES;
    remove_read_directory(&opened.path, 0, &mut budget, sid);
}

fn remove_read_directory(path: &Path, depth: usize, budget: &mut usize, sid: &OwnedSid) {
    if depth > super::super::fs::MAX_SCAN_DEPTH {
        tracing::warn!(target: "neha::computer", event = "computer.fence.revoke_read",
            path = %path.display(), "the revoked grant is deeper than the scan limit");
        return;
    }
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(target: "neha::computer", event = "computer.fence.revoke_read", %error,
                path = %path.display(), "cannot list a revoked grant");
            return;
        }
    };
    for entry in entries {
        if *budget == 0 {
            tracing::warn!(target: "neha::computer", event = "computer.fence.revoke_read",
                path = %path.display(), "the revoked grant is larger than the scan limit");
            return;
        }
        *budget -= 1;
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!(target: "neha::computer", event = "computer.fence.revoke_read", %error,
                    path = %path.display(), "cannot list a revoked grant");
                continue;
            }
        };
        let opened = match super::OpenedPath::open(&entry.path()) {
            Ok(opened) => opened,
            Err(error) => {
                tracing::warn!(target: "neha::computer", event = "computer.fence.revoke_read", %error,
                    path = %entry.path().display(), "cannot open a revoked grant entry");
                continue;
            }
        };
        let directory = opened
            .file
            .metadata()
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false);
        if let Ok(current) = super::read_security(&opened) {
            let removed = remove_read_capability(
                &current,
                sid,
                if directory {
                    SUB_CONTAINERS_AND_OBJECTS_INHERIT
                } else {
                    0
                },
            )
            .and_then(|removed| {
                if removed {
                    write_security(&current, None)?;
                }
                Ok(())
            });
            if let Err(error) = removed {
                tracing::warn!(target: "neha::computer", event = "computer.fence.revoke_read", %error,
                    path = %opened.path.display(), "cannot remove a revoked read ACE");
            }
        }
        if directory {
            remove_read_directory(&opened.path, depth + 1, budget, sid);
        }
    }
}

/// Remembers only authoritative snapshots across channel reconnects.
pub(in crate::local) fn reconcile_grants(bot: &Path, current: &[String]) {
    static GRANTS: LazyLock<Mutex<HashMap<PathBuf, Vec<String>>>> = LazyLock::new(Default::default);
    let _guard = ACL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut table = GRANTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = table.get(bot) {
        let retained = std::cell::LazyCell::new(|| {
            current
                .iter()
                .filter_map(|name| windows_fs::open_write_root(name).ok().map(|(path, _)| path))
                .collect::<Vec<_>>()
        });
        for revoked in old
            .iter()
            .filter(|old| !current.iter().any(|new| new.eq_ignore_ascii_case(old)))
        {
            if let Err(error) = revoke_write_root(bot, revoked, &retained) {
                tracing::warn!(target: "neha::computer", event = "computer.fence.revoke", %error);
            }
        }
    }
    if current.is_empty() {
        table.remove(bot);
    } else {
        table.insert(bot.into(), current.into());
    }
}
