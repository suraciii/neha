//! Windows handle-backed machine filesystem operations.
//!
//! Directory children are opened and created relative to an already verified
//! parent handle through `NtCreateFile(RootDirectory)`. Directory enumeration
//! uses `NtQueryDirectoryFile` on the opened handle. Writes validate the final
//! handle path before truncation and remove newly created objects through the
//! same handles when validation fails.

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, RawHandle};
use std::path::{Component, Path, PathBuf};

use neha::folder::{PathStyle, normalize_recorded_for};
use windows_sys::Win32::Foundation::{
    HANDLE, INVALID_HANDLE_VALUE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_ID_BOTH_DIR_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO, FILE_TYPE_DISK, FileDispositionInfo,
    FileDispositionInfoEx, FileStandardInfo, GetFileInformationByHandle,
    GetFileInformationByHandleEx, GetFileType, GetFinalPathNameByHandleW, READ_CONTROL, ReOpenFile,
    SetFileInformationByHandle,
};

use super::fs::{MAX_LIST_ENTRIES, MAX_SCAN_DEPTH, MAX_SCAN_ENTRIES, is_reparse_point};
use super::{ByteError, RuntimeError};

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
const FILE_CREATE: u32 = 2;
const FILE_CREATED: usize = 2;
const FILE_ID_BOTH_DIRECTORY_INFORMATION: i32 = 37;
const STATUS_SUCCESS: i32 = 0;
const STATUS_NO_MORE_FILES: i32 = 0x8000_0006_u32 as i32;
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

    #[link_name = "NtQueryDirectoryFile"]
    fn NtQueryDirectoryFile(
        file_handle: HANDLE,
        event: HANDLE,
        apc_routine: *const core::ffi::c_void,
        apc_context: *mut core::ffi::c_void,
        io_status_block: *mut IoStatusBlock,
        file_information: *mut core::ffi::c_void,
        length: u32,
        file_information_class: i32,
        return_single_entry: u8,
        file_name: *const UNICODE_STRING,
        restart_scan: u8,
    ) -> i32;
}

/// Opens one ordinary directory without following a reparse point.
pub(super) fn open_directory_path(path: &Path) -> std::io::Result<File> {
    open_directory_path_with_final_access(path, DIRECTORY_READ_ACCESS)
}

/// Opens a directory whose final handle also carries create-child access.
pub(super) fn open_directory_for_write(path: &Path) -> std::io::Result<File> {
    open_directory_path_with_final_access(path, DIRECTORY_WRITE_ACCESS)
}

fn open_directory_path_with_final_access(path: &Path, final_access: u32) -> std::io::Result<File> {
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
        let access = if index + 1 == names.len() {
            final_access
        } else {
            DIRECTORY_READ_ACCESS
        };
        current = open_relative_directory(&current, name, access)?;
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

/// Converts a verbatim Windows path to the DOS spelling used by path comparisons.
pub(super) fn normalize_dos_path(path: &Path) -> PathBuf {
    let path = path.to_string_lossy();
    if let Some(unc) = path.strip_prefix("\\\\?\\UNC\\") {
        PathBuf::from(format!("\\\\{unc}"))
    } else if let Some(stripped) = path.strip_prefix("\\\\?\\") {
        PathBuf::from(stripped)
    } else {
        path.into_owned().into()
    }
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
        match open_relative_directory(&current, name, DIRECTORY_READ_ACCESS) {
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
        Err(_) => match open_relative_directory(&current, last, DIRECTORY_READ_ACCESS) {
            Ok(directory) => opened_path(&directory),
            Err(_) => {
                final_path.push(last);
                Ok(final_path)
            }
        },
    }
}

/// Opens an absolute grant or run directory, checking every component.
pub(super) fn open_write_root(directory: &str) -> std::io::Result<(PathBuf, File)> {
    let normalized = normalize_recorded_for(directory, PathStyle::Windows).map_err(|error| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, error.to_string())
    })?;
    let path = PathBuf::from(normalized);
    if PathStyle::Windows.is_drive_root(&path.to_string_lossy()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a write root cannot be a drive root",
        ));
    }
    let file = open_directory_for_write(&path)?;
    Ok((opened_path(&file)?, file))
}

/// Creates and opens one Bot folder below an opened workspace handle.
pub(super) fn open_or_create_machine_folder(
    workspace: &File,
    name: &OsStr,
    _folder_path: &Path,
) -> Result<File, RuntimeError> {
    match open_relative_directory(workspace, name, DIRECTORY_WRITE_ACCESS) {
        Ok(folder) => Ok(folder),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match create_relative_directory(workspace, name) {
                Ok((folder, _)) => Ok(folder),
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                    let parent = reopen_for_write(workspace).map_err(RuntimeError::Io)?;
                    create_relative_directory(&parent, name)
                        .map(|(folder, _)| folder)
                        .map_err(RuntimeError::Io)
                }
                Err(error) => Err(RuntimeError::Io(error)),
            }
        }
        Err(error) => Err(RuntimeError::Io(error)),
    }
}

/// Scans a Bot folder for links and special files before it becomes writable.
pub(super) fn scan_bot_folder(folder: &File, folder_path: &Path) -> Result<(), RuntimeError> {
    scan_tree(folder, folder_path, None)
}

type CheckAcl<'a> = Option<&'a dyn Fn(&File, &Path) -> Result<(), RuntimeError>>;

pub(super) fn scan_tree(
    folder: &File,
    folder_path: &Path,
    check_acl: CheckAcl<'_>,
) -> Result<(), RuntimeError> {
    let mut budget = MAX_SCAN_ENTRIES;
    scan_directory(
        folder,
        folder_path,
        Path::new(""),
        0,
        &mut budget,
        check_acl,
    )
}

fn scan_directory(
    directory: &File,
    folder_path: &Path,
    relative: &Path,
    depth: usize,
    budget: &mut usize,
    check_acl: CheckAcl<'_>,
) -> Result<(), RuntimeError> {
    if depth > MAX_SCAN_DEPTH {
        return Err(super::fs::unsafe_folder(
            folder_path,
            format!(
                "it has more than {MAX_SCAN_DEPTH} nested directories: {}",
                relative.display()
            ),
        ));
    }
    let entries =
        query_directory_entries(directory, MAX_SCAN_ENTRIES + 1).map_err(RuntimeError::Io)?;
    if entries.len() > MAX_SCAN_ENTRIES {
        return Err(super::fs::unsafe_folder(
            folder_path,
            format!("it has more than {MAX_SCAN_ENTRIES} entries"),
        ));
    }
    for entry in entries {
        if *budget == 0 {
            return Err(super::fs::unsafe_folder(
                folder_path,
                format!("it has more than {MAX_SCAN_ENTRIES} entries"),
            ));
        }
        *budget -= 1;
        let child = relative.join(&entry.name);
        if entry.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(super::fs::unsafe_folder(
                folder_path,
                format!("it contains a reparse point: {}", child.display()),
            ));
        }
        if entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            let opened = open_relative_directory(directory, &entry.name, DIRECTORY_READ_ACCESS)
                .map_err(RuntimeError::Io)?;
            if file_id(&opened).map_err(RuntimeError::Io)? != entry.file_id {
                return Err(RuntimeError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "a workspace directory changed while it was scanned",
                )));
            }
            if let Some(check) = check_acl {
                check(&opened, &folder_path.join(&child))?;
            }
            scan_directory(&opened, folder_path, &child, depth + 1, budget, check_acl)?;
        } else {
            let opened = open_file_metadata(
                directory,
                &entry.name,
                if check_acl.is_some() { READ_CONTROL } else { 0 },
            )
            .map_err(RuntimeError::Io)?;
            if file_id(&opened).map_err(RuntimeError::Io)? != entry.file_id {
                return Err(RuntimeError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "a workspace file changed while it was scanned",
                )));
            }
            if is_reparse_point(&opened.metadata().map_err(RuntimeError::Io)?) {
                return Err(super::fs::unsafe_folder(
                    folder_path,
                    format!("it contains a reparse point: {}", child.display()),
                ));
            }
            let information = file_standard_info(&opened).map_err(RuntimeError::Io)?;
            if information.Directory
                || file_type(&opened).map_err(RuntimeError::Io)? != FILE_TYPE_DISK
            {
                return Err(super::fs::unsafe_folder(
                    folder_path,
                    format!("it contains a special file: {}", child.display()),
                ));
            }
            if information.NumberOfLinks > 1 {
                return Err(super::fs::unsafe_folder(
                    folder_path,
                    format!("it contains a hard link: {}", child.display()),
                ));
            }
            if let Some(check) = check_acl {
                check(&opened, &folder_path.join(&child))?;
            }
        }
    }
    Ok(())
}

/// Opens one regular machine file without following a reparse point.
pub(super) fn open_machine_read(path: &Path) -> std::io::Result<(File, std::fs::Metadata)> {
    let file = open_absolute_file(path)?;
    verify_regular_file(&file)?;
    let metadata = file.metadata()?;
    Ok((file, metadata))
}

fn open_absolute_file(path: &Path) -> std::io::Result<File> {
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
    for name in parents {
        if name == ".." {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the file path contains `..`",
            ));
        }
        current = open_relative_directory(&current, name, DIRECTORY_READ_ACCESS)?;
    }
    if last == ".." {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the file path contains `..`",
        ));
    }
    open_relative(
        &current,
        last,
        FILE_GENERIC_READ,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        FILE_ATTRIBUTE_NORMAL,
    )
    .map(|(file, _)| file)
}

/// Lists one opened ordinary directory through its handle.
///
/// `hide` names the children the reader must not see, so hidden and protected
/// entries never leak their existence through a listing.
pub(super) fn list_opened_directory(
    directory: &File,
    hide: &dyn Fn(&Path) -> bool,
) -> Result<Vec<String>, String> {
    let parent = opened_path(directory).map_err(|error| error.to_string())?;
    let mut lines = query_directory_entries(directory, MAX_LIST_ENTRIES)
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter(|entry| !hide(&parent.join(&entry.name)))
        .map(|entry| {
            let kind = if entry.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                "link"
            } else if entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                "dir"
            } else {
                "file"
            };
            format!("{kind} {}", entry.name.to_string_lossy())
        })
        .collect::<Vec<_>>();
    lines.sort();
    if lines.is_empty() {
        lines.push("(empty)".to_owned());
    }
    Ok(lines)
}

/// Writes one relative file below an opened root without following links.
pub(super) fn write_machine_file(
    folder: &File,
    input: &str,
    bytes: &[u8],
    _mode: Option<u32>,
    validate: &dyn Fn(&Path) -> Result<(), ByteError>,
) -> Result<(), ByteError> {
    let (shown, components) = write_components(input).map_err(ByteError::Failed)?;
    let Some((last, parents)) = components.split_last() else {
        return Err(ByteError::Failed(format!(
            "the path does not name a file: {shown}"
        )));
    };
    verify_directory(folder).map_err(|error| ByteError::Failed(error.to_string()))?;
    validate(&opened_path(folder).map_err(|error| ByteError::Failed(error.to_string()))?)?;
    let mut handles = vec![
        folder
            .try_clone()
            .map_err(|error| ByteError::Failed(format!("cannot use the write root: {error}")))?,
    ];
    let mut created_dirs = Vec::new();
    for (index, name) in parents.iter().enumerate() {
        let parent = handles.last().expect("the root handle is present");
        let access = if index + 1 == parents.len() {
            DIRECTORY_WRITE_ACCESS
        } else {
            DIRECTORY_READ_ACCESS
        };
        match open_relative_directory(parent, name, access) {
            Ok(directory) => {
                let directory_path = match opened_path(&directory) {
                    Ok(path) => path,
                    Err(error) => {
                        drop(handles);
                        cleanup_dirs(created_dirs);
                        return Err(ByteError::Failed(error.to_string()));
                    }
                };
                if let Err(error) = validate(&directory_path) {
                    drop(handles);
                    cleanup_dirs(created_dirs);
                    return Err(error);
                }
                handles.push(directory);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let parent_path = match opened_path(parent) {
                    Ok(path) => path,
                    Err(error) => {
                        drop(handles);
                        cleanup_dirs(created_dirs);
                        return Err(ByteError::Failed(error.to_string()));
                    }
                };
                if let Err(error) = validate(&parent_path) {
                    drop(handles);
                    cleanup_dirs(created_dirs);
                    return Err(error);
                }
                let (directory, directory_created) = match create_relative_directory(parent, name) {
                    Ok(opened) => opened,
                    Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                        let writable = match reopen_for_write(parent) {
                            Ok(writable) => writable,
                            Err(error) => {
                                drop(handles);
                                cleanup_dirs(created_dirs);
                                return Err(ByteError::Failed(error.to_string()));
                            }
                        };
                        match create_relative_directory(&writable, name) {
                            Ok(opened) => opened,
                            Err(error) => {
                                drop(handles);
                                cleanup_dirs(created_dirs);
                                return Err(ByteError::Failed(error.to_string()));
                            }
                        }
                    }
                    Err(error) => {
                        drop(handles);
                        cleanup_dirs(created_dirs);
                        return Err(ByteError::Failed(error.to_string()));
                    }
                };
                let directory_path = match opened_path(&directory) {
                    Ok(path) => path,
                    Err(error) => {
                        if directory_created {
                            created_dirs.push(directory);
                        }
                        drop(handles);
                        cleanup_dirs(created_dirs);
                        return Err(ByteError::Failed(error.to_string()));
                    }
                };
                if let Err(error) = validate(&directory_path) {
                    if directory_created {
                        created_dirs.push(directory);
                    }
                    drop(handles);
                    cleanup_dirs(created_dirs);
                    return Err(error);
                }
                let duplicate = match directory.try_clone() {
                    Ok(duplicate) => duplicate,
                    Err(error) => {
                        if directory_created {
                            created_dirs.push(directory);
                        }
                        drop(handles);
                        cleanup_dirs(created_dirs);
                        return Err(ByteError::Failed(error.to_string()));
                    }
                };
                handles.push(duplicate);
                if directory_created {
                    created_dirs.push(directory);
                }
            }
            Err(error) => {
                drop(handles);
                cleanup_dirs(created_dirs);
                return Err(ByteError::Failed(format!(
                    "cannot open {}: {error}",
                    Path::new(name).display()
                )));
            }
        }
    }
    let parent = handles.last().expect("the root handle is present");
    let parent_path = match opened_path(parent) {
        Ok(path) => path,
        Err(error) => {
            drop(handles);
            cleanup_dirs(created_dirs);
            return Err(ByteError::Failed(error.to_string()));
        }
    };
    if let Err(error) = validate(&parent_path) {
        drop(handles);
        cleanup_dirs(created_dirs);
        return Err(error);
    }
    let (mut file, created) = match open_target_file(parent, last) {
        Ok(opened) => opened,
        Err(error) => {
            drop(handles);
            cleanup_dirs(created_dirs);
            return Err(ByteError::Failed(error));
        }
    };
    let target_path = match opened_path(&file) {
        Ok(path) => path,
        Err(error) => {
            if created {
                delete_open_file(&file);
            }
            drop(file);
            drop(handles);
            cleanup_dirs(created_dirs);
            return Err(ByteError::Failed(error.to_string()));
        }
    };
    if let Err(error) = validate(&target_path) {
        if created {
            delete_open_file(&file);
        }
        drop(file);
        drop(handles);
        cleanup_dirs(created_dirs);
        return Err(error);
    }
    let written = file
        .set_len(0)
        .and_then(|()| file.write_all(bytes))
        .map_err(|error| ByteError::Failed(format!("cannot write {shown}: {error}")));
    if written.is_err() && created {
        delete_open_file(&file);
    }
    drop(file);
    if written.is_err() {
        drop(handles);
        cleanup_dirs(created_dirs);
    }
    written
}

fn open_target_file(parent: &File, name: &OsStr) -> Result<(File, bool), String> {
    refuse_unsafe_target(parent, name).map_err(|error| error.to_string())?;
    let options = FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    match open_relative(
        parent,
        name,
        FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE,
        FILE_OPEN,
        options,
        FILE_ATTRIBUTE_NORMAL,
    ) {
        Ok((file, _)) => {
            verify_regular_file(&file).map_err(|error| error.to_string())?;
            return Ok((file, false));
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            let file = open_relative(
                parent,
                name,
                FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                FILE_OPEN,
                options,
                FILE_ATTRIBUTE_NORMAL,
            )
            .map_err(|error| error.to_string())?
            .0;
            verify_regular_file(&file).map_err(|error| error.to_string())?;
            return Ok((file, false));
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(error.to_string());
        }
        Err(_) => {}
    }
    let create = |parent: &File| {
        open_relative(
            parent,
            name,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE,
            FILE_CREATE,
            options,
            FILE_ATTRIBUTE_NORMAL,
        )
    };
    let (file, created) = match create(parent) {
        Ok(opened) => opened,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            let writable = reopen_for_write(parent).map_err(|error| error.to_string())?;
            create(&writable)
                .map_err(|error| format!("NtCreateFile(FILE_CREATE file) failed: {error}"))?
        }
        Err(error) => {
            return Err(format!("NtCreateFile(FILE_CREATE file) failed: {error}"));
        }
    };
    if let Err(error) = verify_regular_file(&file) {
        delete_open_file(&file);
        return Err(error.to_string());
    }
    Ok((file, created))
}

fn refuse_unsafe_target(parent: &File, name: &OsStr) -> std::io::Result<()> {
    let opened = match open_relative_file_metadata(parent, name) {
        Ok(opened) => opened,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let metadata = opened.metadata()?;
    if is_reparse_point(&metadata) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the target is a reparse point",
        ));
    }
    let information = file_standard_info(&opened)?;
    if information.Directory || file_type(&opened)? != FILE_TYPE_DISK {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the target is not a regular file",
        ));
    }
    if information.NumberOfLinks > 1 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the target is a hard link",
        ));
    }
    Ok(())
}

fn open_relative_directory(parent: &File, name: &OsStr, access: u32) -> std::io::Result<File> {
    let file = open_relative(
        parent,
        name,
        access,
        FILE_OPEN,
        FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        FILE_ATTRIBUTE_DIRECTORY,
    )
    .map(|(file, _)| file)
    .map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("NtCreateFile(FILE_OPEN directory) failed: {error}"),
        )
    })?;
    verify_directory(&file)?;
    Ok(file)
}

fn create_relative_directory(parent: &File, name: &OsStr) -> std::io::Result<(File, bool)> {
    match open_relative(
        parent,
        name,
        FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE,
        FILE_CREATE,
        FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        FILE_ATTRIBUTE_DIRECTORY,
    ) {
        Ok((directory, created)) => {
            if let Err(error) = verify_directory(&directory) {
                cleanup_dirs(vec![directory]);
                return Err(error);
            }
            Ok((directory, created))
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let directory = open_relative_directory(parent, name, DIRECTORY_READ_ACCESS)?;
            verify_directory(&directory)?;
            Ok((directory, false))
        }
        Err(error) => Err(std::io::Error::new(
            error.kind(),
            format!("NtCreateFile(FILE_CREATE directory) failed: {error}"),
        )),
    }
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

/// Opens ACL access to the same directory object the run already verified.
pub(super) fn reopen_security(file: &File) -> std::io::Result<File> {
    use windows_sys::Win32::Storage::FileSystem::{WRITE_DAC, WRITE_OWNER};
    let path = opened_path(file)?;
    let opened = open_directory_path_with_final_access(
        &path,
        DIRECTORY_READ_ACCESS | WRITE_DAC | WRITE_OWNER,
    )?;
    if identity(file)? != identity(&opened)? {
        return Err(std::io::Error::other(
            "the grant directory changed before its ACL was opened",
        ));
    }
    Ok(opened)
}

fn reopen_for_write(file: &File) -> std::io::Result<File> {
    // SAFETY: the original handle is live. ReOpenFile returns a new handle to
    // the same object with the requested directory write access.
    let handle = unsafe {
        ReOpenFile(
            file.as_raw_handle(),
            DIRECTORY_WRITE_ACCESS,
            SHARE_ALL,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::new(
            std::io::Error::last_os_error().kind(),
            format!("ReOpenFile failed: {}", std::io::Error::last_os_error()),
        ));
    }
    // SAFETY: `handle` is a fresh owned handle returned by ReOpenFile.
    Ok(unsafe { File::from_raw_handle(handle as RawHandle) })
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

struct DirectoryEntry {
    name: OsString,
    attributes: u32,
    file_id: i64,
}

fn query_directory_entries(directory: &File, limit: usize) -> std::io::Result<Vec<DirectoryEntry>> {
    let mut buffer = vec![0_usize; 128 * 1024 / std::mem::size_of::<usize>()];
    let mut entries = Vec::new();
    let mut restart_scan = 1_u8;
    loop {
        if entries.len() >= limit {
            break;
        }
        let mut status = IoStatusBlock {
            status: STATUS_SUCCESS,
            information: 0,
        };
        // SAFETY: the directory handle is live and synchronized, and the
        // aligned buffer has the recorded capacity for one directory entry.
        let result = unsafe {
            NtQueryDirectoryFile(
                directory.as_raw_handle(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut status,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * std::mem::size_of::<usize>()) as u32,
                FILE_ID_BOTH_DIRECTORY_INFORMATION,
                1,
                std::ptr::null(),
                restart_scan,
            )
        };
        if result == STATUS_NO_MORE_FILES {
            break;
        }
        if result != STATUS_SUCCESS {
            return Err(nt_error(result, "NtQueryDirectoryFile"));
        }
        if status.information == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "NtQueryDirectoryFile returned no directory entry",
            ));
        }
        restart_scan = 0;
        // SAFETY: NtQueryDirectoryFile wrote one FILE_ID_BOTH_DIR_INFO into the
        // aligned buffer; the name is bounded by the returned byte length.
        let information = unsafe { &*(buffer.as_ptr().cast::<FILE_ID_BOTH_DIR_INFO>()) };
        let name_offset = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
        let name_length = information.FileNameLength as usize / 2;
        if name_offset + name_length * 2 > buffer.len() * std::mem::size_of::<usize>() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "NtQueryDirectoryFile returned an invalid file name",
            ));
        }
        let name = unsafe {
            std::slice::from_raw_parts(
                (buffer.as_ptr().cast::<u8>())
                    .add(name_offset)
                    .cast::<u16>(),
                name_length,
            )
        };
        let name = OsString::from_wide(name);
        if name != "." && name != ".." {
            entries.push(DirectoryEntry {
                name,
                attributes: information.FileAttributes,
                file_id: information.FileId,
            });
        }
    }
    Ok(entries)
}

fn verify_directory(file: &File) -> std::io::Result<()> {
    let metadata = file.metadata()?;
    if is_reparse_point(&metadata) || !metadata.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the opened path is not an ordinary directory",
        ));
    }
    Ok(())
}

fn verify_regular_file(file: &File) -> std::io::Result<()> {
    let metadata = file.metadata()?;
    if is_reparse_point(&metadata) || !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the opened path is not an ordinary regular file",
        ));
    }
    let information = file_standard_info(file)?;
    if information.NumberOfLinks > 1 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the opened path is a hard link",
        ));
    }
    Ok(())
}

fn file_standard_info(file: &File) -> std::io::Result<FILE_STANDARD_INFO> {
    let mut information = FILE_STANDARD_INFO::default();
    // SAFETY: the file handle is live and the output buffer has the recorded size.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStandardInfo,
            std::ptr::from_mut(&mut information).cast(),
            std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(information)
}

fn file_type(file: &File) -> std::io::Result<u32> {
    // SAFETY: the file handle is live and GetFileType only reads it.
    let kind = unsafe { GetFileType(file.as_raw_handle()) };
    if kind == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(kind)
}

fn file_id(file: &File) -> std::io::Result<i64> {
    identity(file).map(|(_, index)| index)
}

fn identity(file: &File) -> std::io::Result<(u32, i64)> {
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file handle is live and the output buffer has the recorded size.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((
        information.dwVolumeSerialNumber,
        ((information.nFileIndexHigh as u64) << 32 | information.nFileIndexLow as u64) as i64,
    ))
}

fn delete_open_file(file: &File) {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the handle is live and the disposition structure has the recorded size.
    let deleted = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&disposition).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } != 0;
    if !deleted {
        tracing::error!(
            target: "neha::computer",
            event = "computer.fs.cleanup_failed",
            error = %std::io::Error::last_os_error(),
            "could not delete a newly created Windows file"
        );
    }
}

fn cleanup_dirs(directories: Vec<File>) {
    for directory in directories.into_iter().rev() {
        let disposition = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
        };
        // SAFETY: the directory handle is live and the disposition structure
        // has the recorded size. Children were removed before their parent.
        let deleted = unsafe {
            SetFileInformationByHandle(
                directory.as_raw_handle(),
                FileDispositionInfoEx,
                std::ptr::from_ref(&disposition).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        } != 0;
        if !deleted {
            tracing::error!(
                target: "neha::computer",
                event = "computer.fs.cleanup_failed",
                error = %std::io::Error::last_os_error(),
                "could not delete a newly created Windows directory"
            );
        }
    }
}

fn write_components(input: &str) -> Result<(String, Vec<OsString>), String> {
    let shown = input;
    if shown.is_empty() {
        return Err("the path is empty".to_owned());
    }
    let path = Path::new(shown);
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => components.push(part.to_os_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "the path uses `..`, which a real Computer does not write through: {shown}"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "the path is absolute; a real Computer writes only inside a write root: {shown}"
                ));
            }
        }
    }
    if components.is_empty() {
        return Err(format!("the path does not name a file: {shown}"));
    }
    Ok((shown.to_owned(), components))
}
