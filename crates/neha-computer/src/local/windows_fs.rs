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
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::{Component, Path, PathBuf};

use neha::folder::{PathStyle, normalize_recorded_for};
use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FileDispositionInfo, FindClose,
    FindFirstFileW,
    FindNextFileW, GetFileInformationByHandle, GetFinalPathNameByHandleW, READ_CONTROL,
    SetFileInformationByHandle, WIN32_FIND_DATAW,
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

/// Converts a verbatim Windows path to the DOS spelling used by path comparisons.
pub(super) fn normalize_dos_path(path: &Path) -> PathBuf {
    PathBuf::from(dos_path(&path.to_string_lossy()))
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
    let mut budget = MAX_SCAN_ENTRIES;
    let root = open_directory_path(folder_path).map_err(RuntimeError::Io)?;
    if !same_file(folder, &root).map_err(RuntimeError::Io)? {
        return Err(RuntimeError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the Bot folder changed before it was scanned",
        )));
    }
    let directory_path = normalize_dos_path(folder_path);
    scan_directory(
        &root,
        &directory_path,
        folder_path,
        Path::new(""),
        0,
        &mut budget,
    )
}

fn scan_directory(
    directory: &File,
    directory_path: &Path,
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
    let entries = find_entries(directory, MAX_SCAN_ENTRIES + 1).map_err(RuntimeError::Io)?;
    if entries.len() > MAX_SCAN_ENTRIES {
        return Err(super::fs::unsafe_folder(
            folder_path,
            format!("it has more than {MAX_SCAN_ENTRIES} entries"),
        ));
    }
    for (name, attributes) in entries {
        if *budget == 0 {
            return Err(super::fs::unsafe_folder(
                folder_path,
                format!("it has more than {MAX_SCAN_ENTRIES} entries"),
            ));
        }
        *budget -= 1;
        let path = directory_path.join(&name);
        let child = relative.join(&name);
        if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(super::fs::unsafe_folder(
                folder_path,
                format!("it contains a reparse point: {}", child.display()),
            ));
        }
        if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            let opened = open_directory_path(&path).map_err(RuntimeError::Io)?;
            let actual = opened_path(&opened).map_err(RuntimeError::Io)?;
            if !actual
                .to_string_lossy()
                .eq_ignore_ascii_case(&path.to_string_lossy())
            {
                return Err(RuntimeError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "a workspace directory changed while it was scanned",
                )));
            }
            scan_directory(&opened, &path, folder_path, &child, depth + 1, budget)?;
        } else {
            let metadata = std::fs::symlink_metadata(&path).map_err(RuntimeError::Io)?;
            if !metadata.is_file() {
                return Err(super::fs::unsafe_folder(
                    folder_path,
                    format!("it contains a special file: {}", child.display()),
                ));
            }
            if is_hard_link(&path, &metadata) {
                return Err(super::fs::unsafe_folder(
                    folder_path,
                    format!("it contains a hard link: {}", child.display()),
                ));
            }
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
    let mut lines = Vec::new();
    for (name, attributes) in
        find_entries(directory, MAX_LIST_ENTRIES).map_err(|error| error.to_string())?
    {
        let kind = if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            "link"
        } else if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            "dir"
        } else {
            "file"
        };
        lines.push(format!("{kind} {name}"));
    }
    lines.sort();
    if lines.is_empty() {
        lines.push("(empty)".to_owned());
    }
    Ok(lines)
}

fn find_entries(directory: &File, limit: usize) -> std::io::Result<Vec<(String, u32)>> {
    let path = opened_path(directory)?;
    let pattern = wide_path(&path.join("*"));
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: the pattern is terminated and `data` is a valid output buffer.
    let search = unsafe { FindFirstFileW(pattern.as_ptr(), &mut data) };
    if search == INVALID_HANDLE_VALUE {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
            return Ok(Vec::new());
        }
        return Err(error);
    }
    let mut entries = Vec::new();
    let mut current = data;
    loop {
        if entries.len() >= limit {
            break;
        }
        let name_length = current
            .cFileName
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(current.cFileName.len());
        let name = String::from_utf16_lossy(&current.cFileName[..name_length]);
        if name != "." && name != ".." {
            entries.push((name, current.dwFileAttributes));
        }
        // SAFETY: the search handle is live and `current` is a valid output buffer.
        if unsafe { FindNextFileW(search, &mut current) } == 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
                // SAFETY: the search handle is owned here and closed exactly once.
                unsafe { FindClose(search) };
                return Err(error);
            }
            break;
        }
    }
    // SAFETY: the search handle is owned here and closed exactly once.
    unsafe { FindClose(search) };
    let after = opened_path(directory)?;
    if !after
        .to_string_lossy()
        .eq_ignore_ascii_case(&path.to_string_lossy())
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the directory changed while it was listed",
        ));
    }
    let reopened = open_directory_path(&path)?;
    if !same_file(directory, &reopened)? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the directory was replaced while it was listed",
        ));
    }
    Ok(entries)
}

fn wide_path(path: &Path) -> Vec<u16> {
    let mut wide = path.as_os_str().encode_wide().collect::<Vec<_>>();
    wide.push(0);
    wide
}

/// Writes one relative file below an opened root without following links.
pub(super) fn write_machine_file(
    folder: &File,
    root_path: &Path,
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
    let root = open_directory_path(root_path)
        .map_err(|error| ByteError::Failed(format!("cannot open the write root: {error}")))?;
    if !same_file(folder, &root).map_err(|error| ByteError::Failed(error.to_string()))? {
        return Err(ByteError::Failed(
            "the write root changed before the file was opened".to_owned(),
        ));
    }
    let mut current = root_path.to_path_buf();
    let mut created_dirs = Vec::new();
    for name in parents {
        let parent = open_directory_path(&current).map_err(|error| {
            ByteError::Failed(format!("cannot open {}: {error}", current.display()))
        })?;
        let _ = parent;
        current.push(name);
        match open_directory_path(&current) {
            Ok(directory) => {
                let _ = directory;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::create_dir(&current) {
                    Ok(()) => created_dirs.push(current.clone()),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => {
                        remove_created_dirs(&mut created_dirs);
                        return Err(ByteError::Failed(format!(
                            "cannot create {}: {error}",
                            current.display()
                        )));
                    }
                }
                if let Err(error) = open_directory_path(&current) {
                    remove_created_dirs(&mut created_dirs);
                    return Err(ByteError::Failed(format!(
                        "cannot open {}: {error}",
                        current.display()
                    )));
                }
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
    let parent_path = current
        .parent()
        .ok_or_else(|| ByteError::Failed(format!("the path does not name a file: {shown}")))?;
    let parent = open_directory_path(parent_path).map_err(|error| {
        ByteError::Failed(format!("cannot open {}: {error}", parent_path.display()))
    })?;
    let (mut file, created, can_delete) = match open_target_file(&current) {
        Ok(opened) => opened,
        Err(error) => {
            remove_created_dirs(&mut created_dirs);
            return Err(ByteError::Failed(error));
        }
    };
    let validation = (|| -> std::io::Result<()> {
        let opened = opened_path(&file)?;
        if !super::path_within(&opened, root_path) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the path left its write root",
            ));
        }
        let parent_after = open_directory_path(parent_path)?;
        if !same_file(&parent, &parent_after)? {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the parent directory changed before the write",
            ));
        }
        Ok(())
    })();
    if let Err(error) = validation {
        if created {
            delete_open_file(&file);
            if !can_delete {
                let _ = std::fs::remove_file(&current);
            }
        }
        remove_created_dirs(&mut created_dirs);
        return Err(ByteError::Failed(format!("cannot write {shown}: {error}")));
    }
    file.set_len(0)
        .and_then(|()| file.write_all(bytes))
        .map_err(|error| ByteError::Failed(format!("cannot write {shown}: {error}")))
}

fn remove_created_dirs(directories: &mut Vec<PathBuf>) {
    while let Some(path) = directories.pop() {
        let _ = std::fs::remove_dir(path);
    }
}

fn open_target_file(path: &Path) -> Result<(File, bool, bool), String> {
    verify_parent_chain(path).map_err(|error| error.to_string())?;
    refuse_unsafe_target(path).map_err(|error| error.to_string())?;
    let mut options = OpenOptions::new();
    options
        .truncate(false)
        .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let mut delete_options = options.clone();
    delete_options.access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE);
    let (file, created, can_delete) = match open_target_with(&delete_options, path, true) {
        Ok(file) => (file, true, true),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            match open_target_with(&options, path, true) {
                Ok(file) => (file, true, false),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    open_target_with(&options, path, false)
                        .map(|file| (file, false, false))
                        .map_err(|error| format!("cannot write {}: {error}", path.display()))?
                }
                Err(error) => return Err(format!("cannot write {}: {error}", path.display())),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            match open_target_with(&delete_options, path, false) {
                Ok(file) => (file, false, true),
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                    open_target_with(&options, path, false)
                        .map(|file| (file, false, false))
                        .map_err(|error| format!("cannot write {}: {error}", path.display()))?
                }
                Err(error) => return Err(format!("cannot write {}: {error}", path.display())),
            }
        }
        Err(error) => return Err(format!("cannot write {}: {error}", path.display())),
    };
    if let Err(error) = verify_regular_file(&file, path) {
        if created {
            delete_open_file(&file);
            if !can_delete {
                let _ = std::fs::remove_file(path);
            }
        }
        return Err(format!("cannot write {}: {error}", path.display()));
    }
    Ok((file, created, can_delete))
}

fn open_target_with(options: &OpenOptions, path: &Path, create_new: bool) -> std::io::Result<File> {
    if create_new {
        options.clone().create_new(true).open(path)
    } else {
        options.open(path)
    }
}

fn delete_open_file(file: &File) {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the file handle is live and the disposition structure has the
    // recorded size. The handle closes immediately after this best-effort call.
    unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&disposition).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        );
    }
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

fn same_file(left: &File, right: &File) -> std::io::Result<bool> {
    let mut left_info = BY_HANDLE_FILE_INFORMATION::default();
    let mut right_info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: both handles are live and each output buffer has the recorded size.
    if unsafe { GetFileInformationByHandle(left.as_raw_handle(), &mut left_info) } == 0
        || unsafe { GetFileInformationByHandle(right.as_raw_handle(), &mut right_info) } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(
        left_info.dwVolumeSerialNumber == right_info.dwVolumeSerialNumber
            && left_info.nFileIndexHigh == right_info.nFileIndexHigh
            && left_info.nFileIndexLow == right_info.nFileIndexLow,
    )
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
