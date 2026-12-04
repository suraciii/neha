//! Windows handle-backed machine filesystem operations.
//!
//! Every directory is opened with `FILE_FLAG_BACKUP_SEMANTICS |
//! FILE_FLAG_OPEN_REPARSE_POINT`; the handle is checked before it is used and
//! its final path is read back through `GetFinalPathNameByHandleW`. Writes walk
//! from the opened root, refuse reparse points and hard links, and re-check the
//! opened target before truncating it.

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::{Component, Path, PathBuf};

use neha::folder::{PathStyle, normalize_recorded_for};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    READ_CONTROL,
};

use super::fs::{
    MAX_LIST_ENTRIES, MAX_SCAN_DEPTH, MAX_SCAN_ENTRIES, is_hard_link, is_reparse_point,
};
use super::{RuntimeError, windows_sandbox};

/// Opens one ordinary directory without following a reparse point.
pub(super) fn open_directory_path(path: &Path) -> std::io::Result<File> {
    open_directory_with_access(path, FILE_GENERIC_READ)
}

fn open_directory_with_access(path: &Path, final_access: u32) -> std::io::Result<File> {
    if !path.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("the directory path is not absolute: {}", path.display()),
        ));
    }
    let mut current = PathBuf::new();
    let mut components = path.components().peekable();
    let mut opened = None;
    while let Some(component) = components.next() {
        match component {
            Component::Prefix(_) => {
                current.push(component);
                if matches!(components.peek(), Some(Component::RootDir)) {
                    current.push(components.next().expect("the peeked root component"));
                }
            }
            Component::RootDir | Component::Normal(_) => current.push(component),
            Component::CurDir => continue,
            Component::ParentDir => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "a directory path cannot contain `..`",
                ));
            }
        }
        let access = if components.peek().is_none() {
            final_access
        } else {
            0
        };
        opened = Some(open_directory_component(&current, access)?);
    }
    opened.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the directory path is empty",
        )
    })
}

fn open_directory_component(path: &Path, final_access: u32) -> std::io::Result<File> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | READ_CONTROL | final_access)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    verify_directory(&file, path)?;
    Ok(file)
}

fn verify_directory(file: &File, path: &Path) -> std::io::Result<()> {
    let metadata = file.metadata()?;
    if is_reparse_point(&metadata) || !metadata.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not an ordinary directory", path.display()),
        ));
    }
    Ok(())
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
    Ok(PathBuf::from(dos_path(&path)))
}

fn dos_path(path: &str) -> String {
    if let Some(unc) = path.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{unc}")
    } else if let Some(stripped) = path.strip_prefix("\\\\?\\") {
        stripped.to_owned()
    } else {
        path.to_owned()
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
    let file = open_directory_path(&path)?;
    Ok((opened_path(&file)?, file))
}

/// Creates and opens one Bot folder below an opened workspace handle.
pub(super) fn open_or_create_machine_folder(
    workspace: &File,
    name: &OsStr,
    _folder_path: &Path,
) -> Result<File, RuntimeError> {
    let workspace = opened_path(workspace).map_err(RuntimeError::Io)?;
    let folder = windows_sandbox::create_verified_directory(&workspace.join(name))
        .map_err(|error| RuntimeError::Io(std::io::Error::other(error.to_string())))?;
    open_directory_path(&folder).map_err(RuntimeError::Io)
}

/// Scans a Bot folder for links and special files before it becomes writable.
pub(super) fn scan_bot_folder(folder: &File, folder_path: &Path) -> Result<(), RuntimeError> {
    let root = opened_path(folder).map_err(RuntimeError::Io)?;
    let mut budget = MAX_SCAN_ENTRIES;
    scan_directory(&root, folder_path, Path::new(""), 0, &mut budget)
}

fn scan_directory(
    directory: &Path,
    folder_path: &Path,
    relative: &Path,
    depth: usize,
    budget: &mut usize,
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
    let entries = std::fs::read_dir(directory).map_err(RuntimeError::Io)?;
    for entry in entries {
        if *budget == 0 {
            return Err(super::fs::unsafe_folder(
                folder_path,
                format!("it has more than {MAX_SCAN_ENTRIES} entries"),
            ));
        }
        *budget -= 1;
        let entry = entry.map_err(RuntimeError::Io)?;
        let path = entry.path();
        let child = relative.join(entry.file_name());
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(RuntimeError::Io(error)),
        };
        if is_reparse_point(&metadata) {
            return Err(super::fs::unsafe_folder(
                folder_path,
                format!("it contains a reparse point: {}", child.display()),
            ));
        }
        if metadata.is_dir() {
            let opened = open_directory_path(&path).map_err(RuntimeError::Io)?;
            scan_directory(
                &opened_path(&opened).map_err(RuntimeError::Io)?,
                folder_path,
                &child,
                depth + 1,
                budget,
            )?;
        } else if metadata.is_file() {
            if is_hard_link(&path, &metadata) {
                return Err(super::fs::unsafe_folder(
                    folder_path,
                    format!("it contains a hard link: {}", child.display()),
                ));
            }
        } else {
            return Err(super::fs::unsafe_folder(
                folder_path,
                format!("it contains a special file: {}", child.display()),
            ));
        }
    }
    Ok(())
}

/// Opens one regular machine file without following a reparse point.
pub(super) fn open_machine_read(path: &Path) -> std::io::Result<(File, std::fs::Metadata)> {
    verify_parent_chain(path)?;
    refuse_unsafe_target(path)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    verify_regular_file(&file, path)?;
    let metadata = file.metadata()?;
    Ok((file, metadata))
}

/// Lists one opened ordinary directory.
pub(super) fn list_opened_directory(directory: &File) -> Result<Vec<String>, String> {
    let path = opened_path(directory).map_err(|error| error.to_string())?;
    let entries = std::fs::read_dir(&path).map_err(|error| error.to_string())?;
    let mut lines = Vec::new();
    for entry in entries.take(MAX_LIST_ENTRIES) {
        let Ok(entry) = entry else { continue };
        let kind = match std::fs::symlink_metadata(entry.path()) {
            Ok(metadata) if is_reparse_point(&metadata) => "link",
            Ok(metadata) if metadata.is_dir() => "dir",
            Ok(metadata) if metadata.is_file() => "file",
            Ok(_) => "?   ",
            Err(_) => "?   ",
        };
        lines.push(format!("{kind} {}", entry.file_name().to_string_lossy()));
    }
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
) -> Result<(), super::ByteError> {
    use super::ByteError;

    let (shown, components) = write_components(input).map_err(ByteError::Failed)?;
    let Some((last, parents)) = components.split_last() else {
        return Err(ByteError::Failed(format!(
            "the path does not name a file: {shown}"
        )));
    };
    let root = opened_path(folder)
        .map_err(|error| ByteError::Failed(format!("cannot use the Bot's folder: {error}")))?;
    let mut current = root.clone();
    for name in parents {
        current.push(name);
        match open_directory_path(&current) {
            Ok(directory) => {
                let _ = directory;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&current).map_err(|error| {
                    ByteError::Failed(format!("cannot create {}: {error}", current.display()))
                })?;
                let _ = open_directory_path(&current).map_err(|error| {
                    ByteError::Failed(format!("cannot open {}: {error}", current.display()))
                })?;
            }
            Err(error) => {
                return Err(ByteError::Failed(format!(
                    "cannot open {}: {error}",
                    current.display()
                )));
            }
        }
    }
    current.push(last);
    let mut file = open_target_file(&current).map_err(ByteError::Failed)?;
    let opened = opened_path(&file).map_err(|error| {
        ByteError::Failed(format!("cannot verify {}: {error}", current.display()))
    })?;
    if !super::path_within(&opened, &root) {
        return Err(ByteError::Failed(format!(
            "the path left its write root: {shown}"
        )));
    }
    file.set_len(0)
        .and_then(|()| file.write_all(bytes))
        .map_err(|error| ByteError::Failed(format!("cannot write {shown}: {error}")))
}

fn open_target_file(path: &Path) -> Result<File, String> {
    verify_parent_chain(path).map_err(|error| error.to_string())?;
    refuse_unsafe_target(path).map_err(|error| error.to_string())?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    verify_regular_file(&file, path)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    Ok(file)
}

fn verify_parent_chain(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        let _ = open_directory_with_access(parent, 0)?;
    }
    Ok(())
}

fn refuse_unsafe_target(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if is_reparse_point(&metadata) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "the path uses a reparse point, which is not followed: {}",
                        path.display()
                    ),
                ));
            }
            if !metadata.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{} is not a regular file", path.display()),
                ));
            }
            if is_hard_link(path, &metadata) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "the path is a hard link, which is not followed: {}",
                        path.display()
                    ),
                ));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn verify_regular_file(file: &File, path: &Path) -> std::io::Result<()> {
    let metadata = file.metadata()?;
    if is_reparse_point(&metadata) || !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not an ordinary regular file", path.display()),
        ));
    }
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file owns a live handle and `information` is a valid output
    // buffer of the recorded size.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    if information.nNumberOfLinks > 1 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "the path is a hard link, which is not followed: {}",
                path.display()
            ),
        ));
    }
    Ok(())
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
