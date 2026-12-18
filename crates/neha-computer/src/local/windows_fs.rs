//! Windows handle-backed machine filesystem operations.
//!
//! Directory children are opened and created relative to an already verified
//! parent handle through `NtCreateFile(RootDirectory)`. Directory enumeration
//! uses `NtQueryDirectoryFile` on the opened handle. Writes validate the final
//! handle path before truncation and remove newly created objects through the
//! same handles when validation fails.

// FFI: Win32 and NT handle-relative file APIs (`NtCreateFile`,
// `NtQueryDirectoryFile`, `GetFinalPathNameByHandleW`).
#![allow(unsafe_code)]

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, RawHandle};
use std::path::{Component, Path, PathBuf};

use windows_sys::Win32::Foundation::{
    HANDLE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, GetFinalPathNameByHandleW, READ_CONTROL,
};

pub(super) use super::fs::normalize_dos_path;
use super::fs::{directory_component_allowed, is_reparse_point};

const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;
const FILE_NON_DIRECTORY_FILE: u32 = 0x0000_0040;
const FILE_TRAVERSE: u32 = 0x0000_0020;
const FILE_LIST_DIRECTORY: u32 = 0x0000_0001;
const FILE_ADD_FILE: u32 = 0x0000_0002;
const FILE_ADD_SUBDIRECTORY: u32 = 0x0000_0004;
const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
const SYNCHRONIZE: u32 = 0x0010_0000;
const DIRECTORY_READ_ACCESS: u32 =
    FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL | FILE_TRAVERSE | SYNCHRONIZE;
const DIRECTORY_WRITE_ACCESS: u32 = DIRECTORY_READ_ACCESS | FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY;
const FILE_OPEN: u32 = 1;
const FILE_CREATED: usize = 2;
const STATUS_SUCCESS: i32 = 0;
const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: HANDLE,
    object_name: *mut UNICODE_STRING,
    attributes: u32,
    security_descriptor: *mut core::ffi::c_void,
    security_quality_of_service: *mut core::ffi::c_void,
}

#[repr(C)]
struct IoStatusBlock {
    status: i32,
    information: usize,
}

unsafe extern "system" {
    #[link_name = "NtCreateFile"]
    fn NtCreateFile(
        file_handle: *mut HANDLE,
        desired_access: u32,
        object_attributes: *const ObjectAttributes,
        io_status_block: *mut IoStatusBlock,
        allocation_size: *const i64,
        file_attributes: u32,
        share_access: u32,
        create_disposition: u32,
        create_options: u32,
        ea_buffer: *const core::ffi::c_void,
        ea_length: u32,
    ) -> i32;
}

/// Opens a Workspace root for writing, allowing junction or reparse-point
/// ancestors (for example OneDrive or a Dev Drive mount) while the final
/// directory itself must still be an ordinary directory.
pub(super) fn open_workspace_for_write(path: &Path) -> std::io::Result<File> {
    open_directory_path_with_final_access(path, DIRECTORY_WRITE_ACCESS, true)
}

pub(super) fn create_verified_directory(path: &Path) -> std::io::Result<PathBuf> {
    walk_verified_directory(path, true, false)
}

/// Creates a Workspace root whose ancestors may be junctions or reparse points,
/// while the Workspace directory itself must still be an ordinary directory.
pub(super) fn create_workspace_directory(path: &Path) -> std::io::Result<PathBuf> {
    walk_verified_directory(path, true, true)
}

fn walk_verified_directory(
    path: &Path,
    create_missing: bool,
    allow_reparse_ancestors: bool,
) -> std::io::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the directory path is not absolute",
        ));
    }
    let mut current = PathBuf::new();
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
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "the directory path contains a parent component",
                ));
            }
        }
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) => {
                let reparse = is_reparse_point(&metadata);
                let is_final = components.peek().is_none();
                if !directory_component_allowed(
                    reparse,
                    metadata.is_dir(),
                    is_final,
                    allow_reparse_ancestors,
                ) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!("{} is not an ordinary directory", current.display()),
                    ));
                }
                if reparse {
                    // An ancestor junction or reparse point may resolve to the
                    // real directory (OneDrive, a Dev Drive mount). Follow it
                    // only to verify the directory it names.
                    if !std::fs::metadata(&current).is_ok_and(|metadata| metadata.is_dir()) {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            format!("{} is not an ordinary directory", current.display()),
                        ));
                    }
                }
            }
            Err(error) if create_missing && error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&current)?;
            }
            Err(error) => return Err(error),
        }
    }
    if current.as_os_str().is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the directory path is empty",
        ));
    }
    let file = open_directory_path_with_final_access(
        &current,
        DIRECTORY_READ_ACCESS,
        allow_reparse_ancestors,
    )?;
    opened_path(&file)
}

fn open_directory_path_with_final_access(
    path: &Path,
    final_access: u32,
    allow_reparse_ancestors: bool,
) -> std::io::Result<File> {
    if !path.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("the directory path is not absolute: {}", path.display()),
        ));
    }
    let names = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_os_string()),
            Component::ParentDir => Some(OsString::from("..")),
            _ => None,
        })
        .collect::<Vec<_>>();
    let mut current = open_volume_root(path)?;
    for (index, name) in names.iter().enumerate() {
        if name == ".." {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "a directory path cannot contain `..`",
            ));
        }
        let is_final = index + 1 == names.len();
        let access = if is_final {
            final_access
        } else {
            DIRECTORY_READ_ACCESS
        };
        current =
            open_relative_directory(&current, name, access, allow_reparse_ancestors && !is_final)?;
    }
    Ok(current)
}

fn open_volume_root(path: &Path) -> std::io::Result<File> {
    let mut root = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => root.push(component),
            _ => break,
        }
    }
    let file = OpenOptions::new()
        .access_mode(DIRECTORY_READ_ACCESS)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(root)?;
    verify_directory(&file)?;
    Ok(file)
}

/// Reads the final DOS path of an opened file or directory.
pub(super) fn opened_path(file: &File) -> std::io::Result<PathBuf> {
    let mut buffer = vec![0_u16; 32_768];
    // SAFETY: the file owns a live handle and the output buffer has the recorded
    // capacity. Flags zero request a normalized DOS path.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    };
    if length == 0 {
        return Err(std::io::Error::last_os_error());
    }
    if length as usize >= buffer.len() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the canonical path is too long",
        ));
    }
    let path = String::from_utf16(&buffer[..length as usize]).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "the path is not UTF-16")
    })?;
    Ok(normalize_dos_path(Path::new(&path)))
}

/// Resolves the existing prefix of a target through verified handles and
/// appends any missing suffix lexically. Short-name aliases therefore compare
/// as the same object as their final paths without creating anything.
pub(super) fn final_target_path(path: &Path) -> std::io::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the file path is not absolute",
        ));
    }
    let names = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_os_string()),
            Component::ParentDir => Some(OsString::from("..")),
            _ => None,
        })
        .collect::<Vec<_>>();
    let (last, parents) = names.split_last().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "the file path is empty")
    })?;
    let mut current = open_volume_root(path)?;
    let mut final_path = opened_path(&current)?;
    for (index, name) in parents.iter().enumerate() {
        if name == ".." {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the file path contains `..`",
            ));
        }
        match open_relative_directory(&current, name, DIRECTORY_READ_ACCESS, false) {
            Ok(directory) => {
                current = directory;
                final_path = opened_path(&current)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                final_path.push(name);
                final_path.extend(&parents[index + 1..]);
                final_path.push(last);
                return Ok(final_path);
            }
            Err(error) => return Err(error),
        }
    }
    if last == ".." {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the file path contains `..`",
        ));
    }
    match open_relative_file_metadata(&current, last) {
        Ok(file) => {
            if is_reparse_point(&file.metadata()?) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "the target is a reparse point",
                ));
            }
            opened_path(&file)
        }
        Err(_) => match open_relative_directory(&current, last, DIRECTORY_READ_ACCESS, false) {
            Ok(directory) => opened_path(&directory),
            Err(_) => {
                final_path.push(last);
                Ok(final_path)
            }
        },
    }
}

pub(super) fn open_machine_read(path: &Path) -> std::io::Result<(File, std::fs::Metadata)> {
    // A native Local read follows the links the machine user's own tools
    // follow, including a junction on the way and a hard link at the end. The
    // caller checks the opened handle's final path against the Computer's own
    // configuration roots, so a link cannot hide one of them.
    let file = std::fs::File::open(path)?;
    let metadata = file.metadata()?;
    Ok((file, metadata))
}

fn open_relative_directory(
    parent: &File,
    name: &OsStr,
    access: u32,
    follow_reparse: bool,
) -> std::io::Result<File> {
    let options = FILE_DIRECTORY_FILE
        | FILE_SYNCHRONOUS_IO_NONALERT
        | if follow_reparse {
            0
        } else {
            FILE_OPEN_REPARSE_POINT
        };
    let file = open_relative(
        parent,
        name,
        access,
        FILE_OPEN,
        options,
        FILE_ATTRIBUTE_DIRECTORY,
    )
    .map(|(file, _)| file)
    .map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("NtCreateFile(FILE_OPEN directory) failed: {error}"),
        )
    })?;
    verify_opened_directory(&file, follow_reparse)?;
    Ok(file)
}

fn open_relative_file_metadata(parent: &File, name: &OsStr) -> std::io::Result<File> {
    open_file_metadata(parent, name, 0)
}

fn open_file_metadata(parent: &File, name: &OsStr, extra: u32) -> std::io::Result<File> {
    open_relative(
        parent,
        name,
        FILE_READ_ATTRIBUTES | extra,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        FILE_ATTRIBUTE_NORMAL,
    )
    .map(|(file, _)| file)
    .map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("NtCreateFile(FILE_OPEN metadata) failed: {error}"),
        )
    })
}

fn open_relative(
    parent: &File,
    name: &OsStr,
    access: u32,
    disposition: u32,
    options: u32,
    attributes: u32,
) -> std::io::Result<(File, bool)> {
    let access = access
        | SYNCHRONIZE
        | if options & FILE_DIRECTORY_FILE != 0 {
            FILE_TRAVERSE
        } else {
            0
        };
    let mut components = Path::new(name).components();
    let Some(Component::Normal(_)) = components.next() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a relative child must be one normal component",
        ));
    };
    if components.next().is_some() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a relative child must be one normal component",
        ));
    }
    let mut wide = name.encode_wide().collect::<Vec<_>>();
    wide.push(0);
    let mut object_name = UNICODE_STRING {
        Length: (name.encode_wide().count() * 2) as u16,
        MaximumLength: (wide.len() * 2) as u16,
        Buffer: wide.as_mut_ptr(),
    };
    let object_attributes = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: parent.as_raw_handle(),
        object_name: &mut object_name,
        attributes: OBJ_CASE_INSENSITIVE,
        security_descriptor: std::ptr::null_mut(),
        security_quality_of_service: std::ptr::null_mut(),
    };
    let mut handle = std::ptr::null_mut();
    let mut status = IoStatusBlock {
        status: STATUS_SUCCESS,
        information: 0,
    };
    // SAFETY: the parent handle is live, the relative name and attribute
    // structures stay alive for the call, and both out-pointers are valid.
    let result = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &object_attributes,
            &mut status,
            std::ptr::null(),
            attributes,
            SHARE_ALL,
            disposition,
            options,
            std::ptr::null(),
            0,
        )
    };
    if result != STATUS_SUCCESS {
        return Err(nt_error(result, name.to_string_lossy().as_ref()));
    }
    if handle.is_null() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "NtCreateFile returned no handle",
        ));
    }
    // SAFETY: `handle` is a fresh owned handle returned by NtCreateFile.
    let file = unsafe { File::from_raw_handle(handle as RawHandle) };
    Ok((file, status.information == FILE_CREATED))
}

fn nt_error(status: i32, context: &str) -> std::io::Error {
    // SAFETY: this function only converts an NTSTATUS value and takes no pointers.
    let code = unsafe { RtlNtStatusToDosError(status) };
    std::io::Error::new(
        std::io::Error::from_raw_os_error(code as i32).kind(),
        format!(
            "{context}: NTSTATUS 0x{:08x} (Win32 error {code})",
            status as u32
        ),
    )
}

/// Returns whether an opened directory handle satisfies the path rule.
///
/// An ancestor opened with `follow_reparse` omits `FILE_OPEN_REPARSE_POINT`,
/// so the I/O manager follows any name-surrogate reparse point (symlink,
/// junction, mount point) before returning the handle. A non-name-surrogate
/// reparse point, such as a OneDrive Files On-Demand cloud directory, stays
/// the opened object and keeps `FILE_ATTRIBUTE_REPARSE_POINT`; such an
/// ancestor only has to be a directory. The final Workspace root and every
/// target resolved for ordinary access must stay an ordinary directory.
fn opened_directory_allowed(reparse: bool, is_dir: bool, follow_reparse: bool) -> bool {
    is_dir && (follow_reparse || !reparse)
}

fn verify_opened_directory(file: &File, follow_reparse: bool) -> std::io::Result<()> {
    let metadata = file.metadata()?;
    if !opened_directory_allowed(
        is_reparse_point(&metadata),
        metadata.is_dir(),
        follow_reparse,
    ) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the opened path is not an ordinary directory",
        ));
    }
    Ok(())
}

fn verify_directory(file: &File) -> std::io::Result<()> {
    verify_opened_directory(file, false)
}

#[cfg(test)]
mod tests {
    use super::opened_directory_allowed;

    #[test]
    fn a_followed_ancestor_cloud_reparse_directory_is_allowed() {
        // Opening an ancestor omits FILE_OPEN_REPARSE_POINT, so a name-surrogate
        // link has already resolved; a cloud placeholder directory (OneDrive
        // Files On-Demand) keeps its reparse attribute and only has to be a
        // directory.
        assert!(opened_directory_allowed(true, true, true));
        assert!(!opened_directory_allowed(true, false, true));
        assert!(opened_directory_allowed(false, true, true));
        assert!(!opened_directory_allowed(false, false, true));
    }

    #[test]
    fn a_final_directory_reparse_point_is_still_refused() {
        assert!(opened_directory_allowed(false, true, false));
        assert!(
            !opened_directory_allowed(true, true, false),
            "the final Workspace root must stay an ordinary directory"
        );
        assert!(!opened_directory_allowed(false, false, false));
        assert!(!opened_directory_allowed(true, false, false));
    }
}
