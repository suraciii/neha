//! File-system actions and path fences for the in-process Computer runtime.
//!
//! This module owns file reads, writes, listings, byte transfers, and the
//! descriptor-relative operations that keep them inside the runtime's fences.
//! [`LocalRuntime`] assembles the runtime and its shell; this module is private
//! so those rules have one implementation without widening the crate's API.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Component, Path, PathBuf};

use std::ffi::OsStr;
#[cfg(unix)]
use std::ffi::OsString;

use crate::action::{ActionResult, ByteError, ToolOutput};
use crate::output::{HEAD_BYTES, TAIL_BYTES, truncate};
use neha::folder::{PathStyle, action_path_for, has_safe_components};

#[cfg(windows)]
use super::windows_fs as win;
use super::{LocalRuntime, MAX_WRITE_BYTES, Mode, RuntimeError};

const MAX_READ_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_LIST_ENTRIES: usize = 1000;
/// How many entries one Bot folder scan may visit.
pub(super) const MAX_SCAN_ENTRIES: usize = 10_000;
/// How many directories below the Bot folder one scan may descend.
pub(super) const MAX_SCAN_DEPTH: usize = 8;

impl LocalRuntime {
    /// The path a model asked for, before any mode's rules apply.
    fn requested(&self, input: &str) -> Result<PathBuf, String> {
        let input = requested_input(input, runtime_path_style())?;
        let requested = Path::new(&input);
        Ok(if requested.is_absolute() {
            requested.to_path_buf()
        } else {
            self.base().join(requested)
        })
    }

    /// Resolves a path in managed mode: everything must stay in the workspace,
    /// and no symlink is followed.
    fn resolve_managed(&self, input: &str) -> Result<PathBuf, String> {
        let joined = self.requested(input)?;
        let mut normalized = PathBuf::new();
        for component in joined.components() {
            match component {
                Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                    normalized.push(component.as_os_str());
                }
                Component::CurDir => {}
                Component::ParentDir => {
                    if !normalized.pop() {
                        return Err(Self::workspace_escape(input));
                    }
                }
            }
        }
        if !path_within(&normalized, &self.root) {
            return Err(Self::workspace_escape(input));
        }

        // A symlink anywhere in the requested path is refused. Checking
        // `exists` would follow a dangling link, and a later write would
        // follow it too.
        let relative =
            relative_to(&normalized, &self.root).ok_or_else(|| Self::workspace_escape(input))?;
        let mut current = self.root.clone();
        for component in relative.components() {
            let Component::Normal(part) = component else {
                continue;
            };
            current.push(part);
            match std::fs::symlink_metadata(&current) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err("the path uses a symlink, which is not followed".to_owned());
                }
                Ok(metadata) if is_reparse_point(&metadata) => {
                    return Err("the path uses a reparse point, which is not followed".to_owned());
                }
                Ok(metadata) if is_hard_link(&current, &metadata) => {
                    return Err("the path uses a hard link, which is not followed".to_owned());
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => {
                    return Err(format!("cannot resolve {}: {error}", current.display()));
                }
            }
        }

        Ok(normalized)
    }

    /// Resolves a read on a real machine: a relative path sits in the Bot's
    /// folder and an absolute path is the machine's own. Reads may reach
    /// anything the machine user can read.
    fn resolve_machine_read(&self, input: &str) -> Result<PathBuf, String> {
        Ok(normalize_path(&self.requested(input)?))
    }

    /// Resolves a read for this mode's rules.
    fn resolve_read(&self, input: &str) -> Result<PathBuf, String> {
        match &self.mode {
            Mode::Managed => self.resolve_managed(input),
            Mode::Machine { .. } => self.resolve_machine_read(input),
        }
    }

    /// Writes bytes to a relative path, following this mode's write rules.
    ///
    /// Returns the path to show a reader (relative to the write root). A
    /// managed workspace keeps its check-then-write path; a real machine writes
    /// only through directory file descriptors, so no symlink is followed and
    /// no check-to-open window exists. `mode` is the mode the written file
    /// keeps, or `None` for the one a plain tool write has.
    fn write_to_root(
        &self,
        input: &str,
        bytes: &[u8],
        mode: Option<u32>,
    ) -> Result<String, ByteError> {
        match &self.mode {
            Mode::Managed => {
                let path = self.resolve_managed(input).map_err(ByteError::Failed)?;
                #[cfg(unix)]
                let relative = path
                    .strip_prefix(&self.root)
                    .map_err(|_| ByteError::Failed(Self::workspace_escape(input)))?;
                #[cfg(unix)]
                {
                    // Walk from the Workspace root descriptor and refuse every
                    // symlink on the way: no path is checked and then opened.
                    let root = std::fs::File::open(&self.root).map_err(|error| {
                        ByteError::Failed(format!("cannot open {}: {error}", self.root.display()))
                    })?;
                    write_machine_file(&root, &relative.to_string_lossy(), bytes, mode, &|_| {
                        Ok(())
                    })?;
                }
                #[cfg(not(unix))]
                {
                    if let Some(parent) = path.parent()
                        && let Err(error) = std::fs::create_dir_all(parent)
                    {
                        return Err(ByteError::Failed(format!(
                            "cannot create {}: {error}",
                            parent.display()
                        )));
                    }
                    std::fs::write(&path, bytes).map_err(|error| {
                        ByteError::Failed(format!("cannot write {}: {error}", path.display()))
                    })?;
                    if let Some(mode) = mode {
                        set_file_mode(&path, mode)?;
                    }
                }

                Ok(self.relative(&path))
            }
            Mode::Machine { folder, .. } => {
                let shown =
                    requested_input(input, runtime_path_style()).map_err(ByteError::Failed)?;
                let path = Path::new(&shown);
                if !path.is_absolute()
                    && path
                        .components()
                        .any(|part| matches!(part, std::path::Component::ParentDir))
                {
                    return Err(ByteError::Failed(format!(
                        "the path uses `..`, which a real Computer does not write through: {shown}"
                    )));
                }
                let target = if path.is_absolute() {
                    normalize_path(path)
                } else {
                    normalize_path(&self.base().join(path))
                };
                #[cfg(windows)]
                let target = super::windows_fs::final_target_path(&target)
                    .map_err(|error| ByteError::Failed(error.to_string()))?;
                if !self.full_access
                    && (self.is_hidden(&target)
                        || self.is_denied(&target)
                        || self.is_protected(&target))
                {
                    return Err(ByteError::Failed(hidden_error(shown)));
                }
                if self.full_access {
                    // Full access writes with the machine user's own rights, so
                    // the machine's root is the write root. The write still goes
                    // through an opened descriptor and no-follow components, so
                    // a path is never re-resolved as a string. A relative path
                    // was resolved against the run's directory above.
                    let root_path = machine_root(&target);
                    let relative = relative_to(&target, &root_path)
                        .ok_or_else(|| ByteError::Failed("the path is not absolute".to_owned()))?;
                    let root = open_directory_path(&root_path).map_err(|error| {
                        ByteError::Failed(format!("cannot open the machine root: {error}"))
                    })?;
                    write_machine_file(&root, &relative.to_string_lossy(), bytes, mode, &|_| {
                        Ok(())
                    })?;
                    return Ok(shown.to_owned());
                }
                let written = if let Some(relative) = relative_to(&target, &self.root) {
                    let relative = relative.to_string_lossy();
                    let validate = |opened: &Path| {
                        if self.is_hidden(opened)
                            || self.is_denied(opened)
                            || self.is_protected(opened)
                        {
                            Err(ByteError::Failed(hidden_error(&shown)))
                        } else {
                            Ok(())
                        }
                    };
                    write_machine_file(folder, &relative, bytes, mode, &validate)?;
                    shown.to_owned()
                } else if let Some((root, write_root)) = self
                    .write_roots
                    .iter()
                    .find(|(root, _)| path_within(&target, root))
                {
                    let relative = relative_to(&target, root).ok_or_else(|| {
                        ByteError::Failed("the path left its write root".to_owned())
                    })?;
                    let relative = relative.to_string_lossy();
                    let validate = |opened: &Path| {
                        if self.is_hidden(opened)
                            || self.is_denied(opened)
                            || self.is_protected(opened)
                        {
                            Err(ByteError::Failed(hidden_error(&shown)))
                        } else {
                            Ok(())
                        }
                    };
                    write_machine_file(write_root, &relative, bytes, mode, &validate)?;
                    shown.to_owned()
                } else if path.is_absolute() {
                    return Err(ByteError::Failed(format!(
                        "the path is absolute and outside the Bot's workspace, its grants, and the run's directory: {shown}"
                    )));
                } else {
                    return Err(ByteError::Failed(format!(
                        "the path is outside the Bot's workspace, its grants, and the run's directory: {shown}"
                    )));
                };
                Ok(written)
            }
        }
    }

    fn relative(&self, path: &Path) -> String {
        relative_to(path, &self.root)
            .map(|relative| relative.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned())
    }

    /// Returns whether a path lies under one of this runtime's hidden roots.
    pub(super) fn is_hidden(&self, path: &Path) -> bool {
        self.system_hidden
            .iter()
            .any(|root| path_within(path, root))
    }

    /// Returns whether a path is denied for the file tools.
    pub(super) fn is_denied(&self, path: &Path) -> bool {
        self.denied.iter().any(|denied| path_within(path, denied))
    }

    /// Returns whether a user-sensitive path is refused even inside a grant.
    ///
    /// This is the file-tool half of the read isolation: the directory is never
    /// created or marked, so the rule holds whether it exists yet or not.
    pub(super) fn is_protected(&self, path: &Path) -> bool {
        self.isolation.refuses(path)
    }

    /// Returns the user-sensitive store a root would inherit over, if any.
    ///
    /// A grant, a run directory, or the run's working directory that holds one
    /// of these paths would let a platform capability inherit across it — on
    /// Windows the folder's read ACE would be inherited by `~/.ssh`, a cloud
    /// credential, or a browser profile. Every platform refuses such a root.
    pub(super) fn protected_below(&self, root: &Path) -> Option<&Path> {
        self.isolation
            .protected()
            .iter()
            .map(PathBuf::as_path)
            .find(|protected| path_within(protected, root))
    }

    /// Whether a directory listing must hide one child.
    ///
    /// A full-access Bot sees the computer as its user does, the Computer's
    /// own configuration included, so only a granted runtime hides anything.
    pub(super) fn hides_listed_child(&self, child: &Path) -> bool {
        !self.full_access
            && (self.is_hidden(child) || self.is_denied(child) || self.is_protected(child))
    }

    /// Opens a file whose bytes this runtime may read.
    ///
    /// A managed read is an ordinary open. A real-machine read opens with
    /// `O_NONBLOCK | O_NOFOLLOW` — a FIFO cannot block it and a symlink is not
    /// followed — requires a regular file, and refuses a descriptor that
    /// resolves under a hidden root.
    fn open_read(&self, path: &Path) -> Result<(std::fs::File, std::fs::Metadata), String> {
        match &self.mode {
            Mode::Managed => self.open_managed_read(path),
            Mode::Machine { .. } => self.open_machine_read(path),
        }
    }

    /// Opens a managed file by walking from the Workspace root through
    /// directory descriptors with `O_NOFOLLOW`, so another Bot that swaps a
    /// path component between the check and the open cannot move the read
    /// outside the Computer.
    #[cfg(unix)]
    fn open_managed_read(&self, path: &Path) -> Result<(std::fs::File, std::fs::Metadata), String> {
        use std::os::fd::{AsRawFd as _, FromRawFd as _};

        let relative = path
            .strip_prefix(&self.root)
            .map_err(|_| Self::workspace_escape(&path.to_string_lossy()))?;
        let mut directory = std::fs::File::open(&self.root)
            .map_err(|error| format!("cannot open {}: {error}", self.root.display()))?;
        let mut components: Vec<_> = relative
            .components()
            .filter_map(|component| match component {
                Component::Normal(part) => Some(part.to_os_string()),
                _ => None,
            })
            .collect();
        let name = components
            .pop()
            .ok_or_else(|| "the path does not name a file".to_owned())?;
        for component in components {
            directory = open_directory_at(&directory, &component)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        }
        let name = c_name(&name)?;
        let flags = libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: `directory` is a live directory descriptor and `name` is
        // NUL-terminated; a successful return is a fresh descriptor owned here.
        let fd = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            return Err(match error.raw_os_error() {
                Some(libc::ELOOP) => {
                    format!(
                        "the path uses a symlink, which is not followed: {}",
                        path.display()
                    )
                }
                Some(libc::ENXIO) => format!("{} is not a regular file", path.display()),
                _ => format!("cannot read {}: {error}", path.display()),
            });
        }
        // SAFETY: `fd` is a fresh descriptor from `openat` and is owned here.
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        let metadata = file
            .metadata()
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if !metadata.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            if metadata.nlink() > 1 {
                return Err(format!(
                    "the path uses a hard link, which is not followed: {}",
                    path.display()
                ));
            }
        }
        Ok((file, metadata))
    }

    /// Managed reads are Unix's descriptor walk; another platform keeps the
    /// check-then-open path because it has no Hosted worker.
    #[cfg(not(unix))]
    fn open_managed_read(&self, path: &Path) -> Result<(std::fs::File, std::fs::Metadata), String> {
        let file = std::fs::File::open(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let metadata = file
            .metadata()
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        Ok((file, metadata))
    }

    /// A real-machine read of one opened regular file.
    ///
    /// The open follows a symlink, as the machine user's own tools do: reading
    /// is limited by the machine user's permissions, not by the write fence.
    /// The hidden check still sees through it, because it reads the opened
    /// descriptor's real path. The open is non-blocking and the descriptor
    /// must hold a regular file, so a FIFO or a device is refused instead of
    /// waited on.
    #[cfg(unix)]
    fn open_machine_read(&self, path: &Path) -> Result<(std::fs::File, std::fs::Metadata), String> {
        use std::os::fd::FromRawFd as _;

        let shown = self.relative(path);
        let name = c_name(path.as_os_str())
            .map_err(|message| format!("cannot read {shown}: {message}"))?;
        let flags = libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC;
        // SAFETY: `name` is NUL-terminated; a successful return is a fresh
        // descriptor this function owns.
        let fd = unsafe { libc::openat(libc::AT_FDCWD, name.as_ptr(), flags) };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            return Err(format!("cannot read {shown}: {error}"));
        }
        // SAFETY: `fd` is a fresh descriptor from `openat` and is owned here.
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        let metadata = file
            .metadata()
            .map_err(|error| format!("cannot read {shown}: {error}"))?;
        if !metadata.is_file() {
            return Err(format!("{shown} is not a regular file"));
        }
        self.refuse_read(&file, path)?;

        Ok((file, metadata))
    }

    /// Opens a Windows machine file through its verified handle.
    #[cfg(windows)]
    fn open_machine_read(&self, path: &Path) -> Result<(std::fs::File, std::fs::Metadata), String> {
        let (file, metadata) = win::open_machine_read(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        self.refuse_read(&file, path)?;
        Ok((file, metadata))
    }

    /// A platform without machine-file descriptors refuses the read.
    #[cfg(not(any(unix, windows)))]
    fn open_machine_read(&self, path: &Path) -> Result<(std::fs::File, std::fs::Metadata), String> {
        Err(format!(
            "a real-machine read is not available on this platform: {}",
            path.display()
        ))
    }

    /// Refuses an opened file or directory a granted Bot may not read.
    ///
    /// The opened descriptor's real path is what counts, not the path the
    /// caller typed: a symlink inside the Bot's folder cannot aim at a hidden
    /// or protected file and have the check miss, and the comparison uses the
    /// resolved spelling so a case-insensitive file system cannot open one
    /// spelling and pass a check on another.
    ///
    /// A granted Bot reads its Workspace, its grants, a selected toolchain, and
    /// the system's runtime environment. Anything else is refused here, which
    /// is what makes the machine user's home unreadable by default. A
    /// full-access runtime skips the check: the owner gave the Bot the machine
    /// user's own rights.
    fn refuse_read(&self, opened: &std::fs::File, path: &Path) -> Result<(), String> {
        if self.full_access {
            return Ok(());
        }
        let shown = path.display();
        let real = opened_path(opened)
            .map_err(|error| format!("cannot verify what {shown} names: {error}"))?;
        #[cfg(target_os = "linux")]
        let real = without_deleted_suffix(real);
        if self.is_hidden(&real) || self.is_denied(&real) || self.is_protected(&real) {
            return Err(hidden_error(shown));
        }
        if self.is_read_allowed(&real) {
            return Ok(());
        }

        Err(format!(
            "the path is outside the Bot's workspace, its grants, and its toolchain: {shown}"
        ))
    }

    /// Whether one resolved path is inside this runtime's read reach.
    ///
    /// A runtime built without read isolation (a test, or a daemon that has not
    /// adopted it) keeps the machine-wide reach: only the hidden, denied, and
    /// protected checks apply.
    fn is_read_allowed(&self, real: &Path) -> bool {
        if !self.isolation.is_enabled() {
            return true;
        }
        if self.isolation.allows_ambient_read(real) {
            return true;
        }

        path_within(real, &self.root)
            || self
                .write_roots
                .iter()
                .chain(&self.read_roots)
                .any(|(root, _)| path_within(real, root))
    }

    /// The stable workspace-fence prefix plus the path the Bot asked for.
    fn workspace_escape(input: &str) -> String {
        format!("the path escapes the workspace: {input}")
    }

    /// Recognizes the raster formats a file read may turn into a picture.
    fn image_format(bytes: &[u8]) -> Option<(&'static str, image::ImageFormat)> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(("PNG", image::ImageFormat::Png))
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(("JPEG", image::ImageFormat::Jpeg))
        } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(("WebP", image::ImageFormat::WebP))
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(("GIF", image::ImageFormat::Gif))
        } else {
            None
        }
    }

    pub(super) fn read_file(&self, path: &str) -> ActionResult {
        let path = match self.resolve_read(path) {
            Ok(path) => path,
            Err(error) => return ActionResult::failed(error),
        };
        let (mut file, metadata) = match self.open_read(&path) {
            Ok(opened) => opened,
            Err(error) => return ActionResult::failed(error),
        };
        if !metadata.is_file() {
            return ActionResult::failed(format!("{} is not a file", self.relative(&path)));
        }
        let length = metadata.len();
        let mut bytes = Vec::new();
        let read: std::io::Result<Option<Vec<u8>>> = if length <= MAX_READ_BYTES as u64 {
            (&mut file)
                .take(MAX_READ_BYTES as u64)
                .read_to_end(&mut bytes)
                .map(|_| None)
        } else {
            read_head_and_tail(&mut file, length, &mut bytes)
        };
        let tail = match read {
            Ok(Some(tail)) => Some(tail),
            Ok(None) => None,
            Err(error) => {
                return ActionResult::failed(format!("cannot read {}: {error}", path.display()));
            }
        };
        let shown = self.relative(&path);
        if let Some((name, format)) = Self::image_format(&bytes) {
            if length > MAX_READ_BYTES as u64 {
                return ActionResult::failed(format!(
                    "the image is larger than the {MAX_READ_BYTES}-byte read limit: {shown}"
                ));
            }
            return match crate::picture::encode_image(&bytes, format) {
                Ok(picture) => {
                    let summary = format!(
                        "image: {shown} ({name}, {}x{}, {length} bytes)",
                        picture.display_width, picture.display_height
                    );
                    self.keep_picture(picture);
                    ActionResult::succeeded(ToolOutput::full(summary))
                }
                Err(error) => ActionResult::failed(format!("cannot read image {shown}: {error}")),
            };
        }
        let output = match tail {
            Some(tail) => join_head_and_tail(&bytes, &tail, length),
            None => truncate(String::from_utf8_lossy(&bytes).into_owned()),
        };

        ActionResult::succeeded(output)
    }

    pub(super) fn write_file(&self, path: &str, content: &str) -> ActionResult {
        if content.len() > MAX_WRITE_BYTES {
            return ActionResult::failed(format!(
                "the content is larger than {MAX_WRITE_BYTES} bytes"
            ));
        }
        match self.write_to_root(path, content.as_bytes(), None) {
            Ok(shown) => ActionResult::succeeded(ToolOutput::full(format!(
                "wrote {} bytes to {shown}",
                content.len()
            ))),
            Err(error) => ActionResult::failed(error.to_string()),
        }
    }

    pub(super) fn list_files(&self, path: &str) -> ActionResult {
        let path = match self.resolve_read(path) {
            Ok(path) => path,
            Err(error) => return ActionResult::failed(error),
        };
        let lines = match &self.mode {
            Mode::Managed => match self.list_managed_directory(&path) {
                Ok(lines) => lines,
                Err(error) => return ActionResult::failed(error),
            },
            Mode::Machine { .. } => match self.list_machine_directory(&path) {
                Ok(lines) => lines,
                Err(error) => return ActionResult::failed(error),
            },
        };

        ActionResult::succeeded(truncate(lines.join("\n")))
    }

    /// Lists one open directory, so an entry's kind and the listing come from
    /// the same descriptor.
    #[cfg(unix)]
    fn list_managed_directory(&self, path: &Path) -> Result<Vec<String>, String> {
        let relative = path
            .strip_prefix(&self.root)
            .map_err(|_| Self::workspace_escape(&path.to_string_lossy()))?;
        let mut directory = std::fs::File::open(&self.root)
            .map_err(|error| format!("cannot open {}: {error}", self.root.display()))?;
        for component in relative.components() {
            let Component::Normal(part) = component else {
                continue;
            };
            directory = open_directory_at(&directory, part)
                .map_err(|error| format!("cannot list {}: {error}", self.relative(path)))?;
        }
        list_opened_directory(&directory, &self.relative(path), &|_| false)
    }

    /// Managed listings use the descriptor walk; another platform keeps the
    /// path check because it has no Hosted worker.
    #[cfg(not(unix))]
    fn list_managed_directory(&self, path: &Path) -> Result<Vec<String>, String> {
        match std::fs::read_dir(path) {
            Ok(entries) => Ok(list_entries(entries, path, &|child| {
                self.hides_listed_child(child)
            })),
            Err(error) => Err(format!("cannot list {}: {error}", self.relative(path))),
        }
    }

    /// Lists one directory of a real machine through the descriptor it opened.
    ///
    /// The directory is opened once with `O_DIRECTORY | O_NOFOLLOW`, checked
    /// against the hidden roots, and then walked through that same descriptor:
    /// a path swapped in between the check and the walk cannot change what is
    /// listed.
    #[cfg(unix)]
    fn list_machine_directory(&self, path: &Path) -> Result<Vec<String>, String> {
        use std::os::fd::FromRawFd as _;

        let shown = self.relative(path);
        let name = c_name(path.as_os_str())
            .map_err(|message| format!("cannot list {shown}: {message}"))?;
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: `name` is NUL-terminated; a successful return is a fresh
        // descriptor this function owns.
        let fd = unsafe { libc::openat(libc::AT_FDCWD, name.as_ptr(), flags) };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            return Err(match error.raw_os_error() {
                Some(libc::ELOOP) => {
                    format!("the path is a symlink, which is not listed: {shown}")
                }
                _ => format!("cannot list {shown}: {error}"),
            });
        }
        // SAFETY: `fd` is a fresh descriptor from `openat` and is owned here.
        let directory = unsafe { std::fs::File::from_raw_fd(fd) };
        self.refuse_read(&directory, path)?;
        list_opened_directory(&directory, &self.relative(path), &|child| {
            self.hides_listed_child(child)
        })
    }

    /// Lists a Windows machine directory through its verified handle.
    #[cfg(windows)]
    fn list_machine_directory(&self, path: &Path) -> Result<Vec<String>, String> {
        let directory = win::open_directory_path(path)
            .map_err(|error| format!("cannot list {}: {error}", self.relative(path)))?;
        self.refuse_read(&directory, path)?;
        win::list_opened_directory(&directory, &|child| self.hides_listed_child(child))
    }

    /// Lists a directory on a system without real-drive descriptors.
    #[cfg(not(any(unix, windows)))]
    fn list_machine_directory(&self, _path: &Path) -> Result<Vec<String>, String> {
        Err("a real Computer lists only on Unix".to_owned())
    }

    /// Reads one File's bytes through this runtime's file rules.
    #[allow(clippy::manual_async_fn)]
    pub(super) fn read_bytes_future(
        &self,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, ByteError>> + Send {
        let resolved = self.resolve_read(path);
        async move {
            let path = resolved.map_err(ByteError::Failed)?;
            let (file, metadata) = self.open_read(&path).map_err(ByteError::Failed)?;
            if !metadata.is_file() {
                return Err(ByteError::Failed(format!(
                    "{} is not a file",
                    path.display()
                )));
            }
            if metadata.len() > neha::file::MAX_FILE_BYTES {
                return Err(ByteError::Failed(format!(
                    "the file is larger than {} bytes",
                    neha::file::MAX_FILE_BYTES
                )));
            }
            read_file_bounded(
                file,
                neha::file::MAX_FILE_BYTES,
                &path.display().to_string(),
            )
        }
    }

    /// Writes one File's bytes through this runtime's write rules.
    #[allow(clippy::manual_async_fn)]
    pub(super) fn write_bytes_future(
        &self,
        path: &str,
        bytes: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<(), ByteError>> + Send {
        let path = path.to_owned();
        async move {
            if bytes.len() as u64 > neha::file::MAX_FILE_BYTES {
                return Err(ByteError::Failed(format!(
                    "the content is larger than {} bytes",
                    neha::file::MAX_FILE_BYTES
                )));
            }
            self.write_to_root(&path, &bytes, None).map(|_shown| ())
        }
    }
}

/// The path style the daemon's local runtime speaks.
const fn runtime_path_style() -> PathStyle {
    if cfg!(windows) {
        PathStyle::Windows
    } else {
        PathStyle::Posix
    }
}

/// Normalizes one raw file argument at the same edge as the Space.
///
/// POSIX trims the User's input once. Windows keeps it exact, folds its
/// separators and drive case, and refuses component names its filesystem would
/// silently rewrite.
fn requested_input(input: &str, style: PathStyle) -> Result<String, String> {
    if input.is_empty() || (style == PathStyle::Posix && input.trim().is_empty()) {
        return Err("the path is empty".to_owned());
    }
    let normalized = action_path_for(input, style)
        .ok_or_else(|| "the path is not valid for this Computer".to_owned())?;
    if style == PathStyle::Windows && !has_safe_components(&normalized, style) {
        return Err("the path contains a component this Computer cannot name safely".to_owned());
    }

    Ok(normalized)
}

/// Returns whether one hidden root is a file rather than a directory.
pub(super) fn hidden_is_file(root: &Path) -> bool {
    std::fs::metadata(root).is_ok_and(|metadata| metadata.is_file())
}

/// Normalizes `.` and `..` without touching the file system; an absolute path
/// stops at `/`.

/// Windows reparse points, including junctions, are not followed by the
/// managed file tools. The attribute check also covers a link without a
/// recognisable symlink tag.
#[cfg(windows)]
pub(super) fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    metadata.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_metadata: &std::fs::Metadata) -> bool {
    false
}

/// A file with more than one hard link may name an object outside the Bot's
/// folder; the managed tools refuse it rather than write through it.
#[cfg(windows)]
pub(super) fn is_hard_link(path: &std::path::Path, metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::io::AsRawHandle as _;

    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    if !metadata.is_file() {
        return false;
    }
    let Ok(file) = std::fs::File::open(path) else {
        // A file that exists but cannot be inspected is not safe to write.
        return true;
    };
    let mut information = unsafe { std::mem::zeroed::<BY_HANDLE_FILE_INFORMATION>() };
    let inspected =
        unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut information) };
    inspected == 0 || information.nNumberOfLinks > 1
}

#[cfg(unix)]
pub(super) fn is_hard_link(_path: &std::path::Path, metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    metadata.is_file() && metadata.nlink() > 1
}

#[cfg(not(any(unix, windows)))]
fn is_hard_link(_path: &std::path::Path, _metadata: &std::fs::Metadata) -> bool {
    false
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() && !normalized.has_root() {
                    normalized.push("..");
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }

    normalized
}

/// Returns whether `path` is `root` or lies below it, with the platform's
/// component comparison rules.
pub(super) fn path_within(path: &Path, root: &Path) -> bool {
    relative_to(path, root).is_some()
}

/// Returns the relative part of `path` below `root`, always requiring a
/// component boundary.
///
/// Windows and macOS name the same object whatever the letter case: NTFS and
/// APFS are case-insensitive, so `/Users/alice/.SSH/id_ed25519` is the same
/// file as `~/.ssh/id_ed25519`. The comparison follows the file system there,
/// because a case-sensitive prefix check would let a path reach a protected
/// store or escape a grant through another spelling.
pub(super) fn relative_to(path: &Path, root: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let path = super::windows_fs::normalize_dos_path(path);
        let root = super::windows_fs::normalize_dos_path(root);
        relative_components(path.as_path(), &root, true)
    }
    #[cfg(target_os = "macos")]
    {
        relative_components(path, root, true)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        relative_components(path, root, false)
    }
}

/// The relative part of `path` below `root`, with an optional ASCII-case
/// comparison per component.
///
/// The platform wrappers choose the comparison; keeping it as one function
/// lets a Linux test exercise the case-insensitive branch macOS uses.
fn relative_components(path: &Path, root: &Path, ignore_ascii_case: bool) -> Option<PathBuf> {
    let mut remaining = path.components();
    for expected in root.components() {
        let actual = remaining.next()?;
        let matches = if ignore_ascii_case {
            actual
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&expected.as_os_str().to_string_lossy())
        } else {
            actual.as_os_str() == expected.as_os_str()
        };
        if !matches {
            return None;
        }
    }
    let mut relative = PathBuf::new();
    for component in remaining {
        match component {
            Component::Normal(part) => relative.push(part),
            Component::CurDir => {}
            Component::ParentDir => return None,
            Component::Prefix(_) | Component::RootDir => return None,
        }
    }
    Some(relative)
}

/// Returns the filesystem root that contains one absolute machine path.
pub(super) fn machine_root(_path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let mut root = PathBuf::new();
        for component in _path.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => root.push(component),
                _ => break,
            }
        }
        root
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/")
    }
}

/// The message a real-mode read or write returns for a hidden path.
///
/// It names the path but never carries any of its bytes: a refused read must
/// not put the credential it protects into the model's context.
fn hidden_error(shown: impl std::fmt::Display) -> String {
    format!("the path is hidden from this Computer: {shown}")
}

/// Resolves the real path of an opened file or directory.
///
/// Linux exposes the current path through procfs.
#[cfg(target_os = "linux")]
pub(super) fn opened_path(opened: &std::fs::File) -> std::io::Result<PathBuf> {
    use std::os::fd::AsRawFd as _;

    std::fs::read_link(format!("/proc/self/fd/{}", opened.as_raw_fd()))
}

/// Darwin obtains the current vnode path from the open descriptor.
#[cfg(target_os = "macos")]
pub(super) fn opened_path(opened: &std::fs::File) -> std::io::Result<PathBuf> {
    use std::os::{fd::AsRawFd as _, unix::ffi::OsStrExt as _};

    let mut path = [0u8; libc::PATH_MAX as usize];
    // SAFETY: F_GETPATH writes at most PATH_MAX bytes into this buffer.
    if unsafe { libc::fcntl(opened.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let path = std::ffi::CStr::from_bytes_until_nul(&path).map_err(std::io::Error::other)?;
    Ok(PathBuf::from(OsStr::from_bytes(path.to_bytes())))
}

/// Reads a Windows handle's final DOS path.
#[cfg(windows)]
pub(super) fn opened_path(opened: &std::fs::File) -> std::io::Result<PathBuf> {
    win::opened_path(opened)
}

/// Refuses to guess an opened file's real path on a system without `/proc`.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(super) fn opened_path(_opened: &std::fs::File) -> std::io::Result<PathBuf> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "this system does not name an opened file's path",
    ))
}

/// Drops the ` (deleted)` marker `/proc/self/fd` adds to an unlinked file, so
/// a root that still names the file's place is still recognized.
#[cfg(target_os = "linux")]
fn without_deleted_suffix(path: PathBuf) -> PathBuf {
    let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str) else {
        return path;
    };
    let Some(name) = name.strip_suffix(" (deleted)") else {
        return path;
    };

    path.with_file_name(name)
}

/// Lists one open directory through its descriptor.
#[cfg(unix)]
fn list_opened_directory(
    directory: &std::fs::File,
    shown: &str,
    hide: &dyn Fn(&Path) -> bool,
) -> Result<Vec<String>, String> {
    use std::os::fd::AsRawFd as _;

    // Children are judged by the directory's resolved spelling, so a
    // case-insensitive file system cannot present one spelling of a protected
    // entry to the check and another to the reader.
    let parent = opened_path(directory)
        .map_err(|error| format!("cannot verify what {shown} names: {error}"))?;
    let duplicate = unsafe { libc::dup(directory.as_raw_fd()) };
    if duplicate < 0 {
        return Err(format!(
            "cannot list {shown}: {}",
            std::io::Error::last_os_error()
        ));
    }
    let stream = unsafe { libc::fdopendir(duplicate) };
    if stream.is_null() {
        let error = std::io::Error::last_os_error();
        // SAFETY: `duplicate` is still ours when `fdopendir` fails.
        unsafe { libc::close(duplicate) };
        return Err(format!("cannot list {shown}: {error}"));
    }
    let mut lines = Vec::new();
    let result = (|| -> std::io::Result<()> {
        while let Some(name) = next_directory_entry(stream)? {
            if lines.len() == MAX_LIST_ENTRIES {
                break;
            }
            if hide(&parent.join(&name)) {
                continue;
            }
            let kind = match fstatat(directory, &name) {
                Ok(metadata) => match metadata.st_mode & libc::S_IFMT {
                    libc::S_IFDIR => "dir ",
                    libc::S_IFLNK => "link",
                    libc::S_IFREG => "file",
                    _ => "?   ",
                },
                Err(_) => "?   ",
            };
            lines.push(format!("{kind} {}", name.to_string_lossy()));
        }

        Ok(())
    })();
    // SAFETY: `stream` is the open directory stream created above.
    unsafe { libc::closedir(stream) };
    result.map_err(|error| format!("cannot list {shown}: {error}"))?;
    lines.sort();
    if lines.is_empty() {
        lines.push("(empty)".to_owned());
    }

    Ok(lines)
}

/// Renders the entries of a managed directory, one per line.
#[cfg(not(unix))]
fn list_entries(
    entries: std::fs::ReadDir,
    parent: &Path,
    hide: &dyn Fn(&Path) -> bool,
) -> Vec<String> {
    let mut lines = Vec::new();
    for entry in entries.take(MAX_LIST_ENTRIES) {
        let Ok(entry) = entry else { continue };
        if hide(&parent.join(entry.file_name())) {
            continue;
        }
        let kind = match entry.file_type() {
            Ok(kind) if kind.is_dir() => "dir ",
            Ok(kind) if kind.is_symlink() => "link",
            Ok(_) => "file",
            Err(_) => "?   ",
        };
        lines.push(format!("{kind} {}", entry.file_name().to_string_lossy()));
    }
    lines.sort();
    if lines.is_empty() {
        lines.push("(empty)".to_owned());
    }

    lines
}

/// Reads at most `limit` bytes, refusing a file that grew past the limit after
/// its length was checked.
///
/// The read stops after `limit + 1` bytes, so a file another process keeps
/// appending to can never put more than one File's worth of bytes in memory.
pub(super) fn read_file_bounded(
    reader: impl std::io::Read,
    limit: u64,
    shown: &str,
) -> Result<Vec<u8>, ByteError> {
    let mut bytes = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| ByteError::Failed(format!("cannot read {shown}: {error}")))?;
    if bytes.len() as u64 > limit {
        return Err(ByteError::Failed(format!(
            "the file is larger than {limit} bytes"
        )));
    }

    Ok(bytes)
}

/// Builds the refusal a Bot folder that cannot be served gets.
pub(super) fn unsafe_folder(folder_path: &Path, problem: impl std::fmt::Display) -> RuntimeError {
    RuntimeError::UnsafeFolder(format!(
        "{problem}; clean {} and start again (the default is ~/Neha/<bot-id>)",
        folder_path.display()
    ))
}

/// Opens the Bot's folder under `workspace`, creating it when absent.
///
/// `open_directory_at` never follows a symlink, so neither a Bot folder that
/// is a symlink nor one that is not a directory is ever served.
#[cfg(unix)]
pub(super) fn open_or_create_machine_folder(
    workspace: &std::fs::File,
    name: &OsStr,
    folder_path: &Path,
) -> Result<std::fs::File, RuntimeError> {
    use std::os::fd::AsRawFd as _;

    match open_directory_at(workspace, name) {
        Ok(folder) => Ok(folder),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let name_c = c_name(name).map_err(|message| {
                unsafe_folder(folder_path, format!("its name is not usable: {message}"))
            })?;
            // SAFETY: `workspace` is a live directory descriptor and `name_c`
            // is NUL-terminated; `mkdirat` takes no ownership of it.
            let created = unsafe { libc::mkdirat(workspace.as_raw_fd(), name_c.as_ptr(), 0o755) };
            if created != 0 {
                let error = std::io::Error::last_os_error();
                // Another writer may have created it between open and mkdir.
                if error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(RuntimeError::Io(error));
                }
            }
            open_directory_at(workspace, name)
                .map_err(|error| folder_open_error(workspace, name, error, folder_path))
        }
        Err(error) => Err(folder_open_error(workspace, name, error, folder_path)),
    }
}

/// Names the reason a Bot folder could not be opened as a directory.
#[cfg(unix)]
fn folder_open_error(
    workspace: &std::fs::File,
    name: &OsStr,
    error: std::io::Error,
    folder_path: &Path,
) -> RuntimeError {
    match error.raw_os_error() {
        Some(libc::ELOOP) => unsafe_folder(folder_path, "it is a symlink"),
        // A symlink opened with `O_DIRECTORY | O_NOFOLLOW` is not a directory,
        // and Linux may name it either way.
        Some(libc::ENOTDIR) if is_symlink_at(workspace, name) => {
            unsafe_folder(folder_path, "it is a symlink")
        }
        Some(libc::ENOTDIR) => unsafe_folder(folder_path, "it is not a directory"),
        _ => RuntimeError::Io(error),
    }
}

/// Creates and opens a Windows Bot folder below its verified workspace.
#[cfg(windows)]
pub(super) fn open_or_create_machine_folder(
    workspace: &std::fs::File,
    name: &OsStr,
    folder_path: &Path,
) -> Result<std::fs::File, RuntimeError> {
    win::open_or_create_machine_folder(workspace, name, folder_path)
}

/// Scans a Bot's folder once, refusing links and special files.
///
/// The scan is bounded: at most [`MAX_SCAN_ENTRIES`] entries and
/// [`MAX_SCAN_DEPTH`] directories below the folder. A folder beyond either
/// bound is refused rather than trusted.
#[cfg(unix)]
pub(super) fn scan_bot_folder(
    folder: &std::fs::File,
    folder_path: &Path,
) -> Result<(), RuntimeError> {
    let mut budget = MAX_SCAN_ENTRIES;
    scan_directory(folder, folder_path, Path::new(""), 0, &mut budget)
}

/// Scans a Windows Bot folder for reparse points, hard links, and special files.
#[cfg(windows)]
pub(super) fn scan_bot_folder(
    folder: &std::fs::File,
    folder_path: &Path,
) -> Result<(), RuntimeError> {
    win::scan_bot_folder(folder, folder_path)
}

/// Scans one directory of a Bot folder, refusing what a write must not meet.
#[cfg(unix)]
fn scan_directory(
    directory: &std::fs::File,
    folder_path: &Path,
    relative: &Path,
    depth: usize,
    budget: &mut usize,
) -> Result<(), RuntimeError> {
    if depth > MAX_SCAN_DEPTH {
        return Err(unsafe_folder(
            folder_path,
            format!(
                "it has more than {MAX_SCAN_DEPTH} nested directories: {}",
                relative.display()
            ),
        ));
    }
    // Open `.` afresh instead of `dup`: a duplicate shares the directory
    // offset, so a second scan of a cached descriptor would start at EOF and
    // silently see no entries at all.
    use std::os::fd::IntoRawFd as _;
    let opened = match open_directory_at(directory, std::ffi::OsStr::new(".")) {
        Ok(opened) => opened,
        Err(error) => return Err(RuntimeError::Io(error)),
    };
    let stream = unsafe { libc::fdopendir(opened.into_raw_fd()) };
    if stream.is_null() {
        return Err(RuntimeError::Io(std::io::Error::last_os_error()));
    }
    let result = scan_entries(directory, folder_path, relative, depth, budget, stream);
    // SAFETY: `stream` is the open directory stream created above.
    unsafe { libc::closedir(stream) };

    result
}

/// Visits the entries of one open directory, bounded by `budget`.
#[cfg(unix)]
fn scan_entries(
    directory: &std::fs::File,
    folder_path: &Path,
    relative: &Path,
    depth: usize,
    budget: &mut usize,
    stream: *mut libc::DIR,
) -> Result<(), RuntimeError> {
    while let Some(name) = next_directory_entry(stream).map_err(RuntimeError::Io)? {
        if *budget == 0 {
            return Err(unsafe_folder(
                folder_path,
                format!("it has more than {MAX_SCAN_ENTRIES} entries"),
            ));
        }
        *budget -= 1;
        let child = relative.join(&name);
        let metadata = match fstatat(directory, &name) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(RuntimeError::Io(error)),
        };
        match metadata.st_mode & libc::S_IFMT {
            libc::S_IFLNK => {
                return Err(unsafe_folder(
                    folder_path,
                    format!("it contains a symlink: {}", child.display()),
                ));
            }
            libc::S_IFDIR => {
                let child_directory = open_directory_at(directory, &name)
                    .map_err(|error| folder_open_error(directory, &name, error, folder_path))?;
                scan_directory(&child_directory, folder_path, &child, depth + 1, budget)?;
            }
            libc::S_IFREG => {
                if metadata.st_nlink > 1 {
                    return Err(unsafe_folder(
                        folder_path,
                        format!(
                            "it contains a hard link ({} links): {}",
                            metadata.st_nlink,
                            child.display()
                        ),
                    ));
                }
            }
            _ => {
                return Err(unsafe_folder(
                    folder_path,
                    format!("it contains a special file: {}", child.display()),
                ));
            }
        }
    }

    Ok(())
}

/// Reads one entry from an open directory stream, or `None` at its end.
#[cfg(unix)]
fn next_directory_entry(stream: *mut libc::DIR) -> std::io::Result<Option<OsString>> {
    use std::os::unix::ffi::OsStrExt as _;

    loop {
        clear_errno();
        // SAFETY: `stream` is an open directory stream owned by the caller.
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            let error = std::io::Error::last_os_error();
            // A cleared errno of 0 means the end of the stream, not a failure.
            return if error.raw_os_error() == Some(0) {
                Ok(None)
            } else {
                Err(error)
            };
        }
        // SAFETY: `entry` points at a valid entry for the life of `stream`.
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        let name = OsStr::from_bytes(name.to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        return Ok(Some(name.to_owned()));
    }
}

/// Clears the thread's errno before `readdir`, which reports its end that way.
#[cfg(all(unix, target_os = "linux"))]
fn clear_errno() {
    // SAFETY: the thread's errno slot is always valid to write.
    unsafe { *libc::__errno_location() = 0 };
}

/// Clears the thread's errno before `readdir`, which reports its end that way.
#[cfg(target_os = "macos")]
fn clear_errno() {
    // SAFETY: Darwin returns this thread's errno slot.
    unsafe { *libc::__error() = 0 };
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn clear_errno() {}
/// Stats one entry of a directory without following a symlink.
#[cfg(unix)]
fn fstatat(directory: &std::fs::File, name: &OsStr) -> std::io::Result<libc::stat> {
    use std::os::fd::AsRawFd as _;

    let name = c_name(name)
        .map_err(|message| std::io::Error::new(std::io::ErrorKind::InvalidInput, message))?;
    // SAFETY: `stat` is a plain C structure owned here.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `directory` is a live descriptor, `name` is NUL-terminated, and
    // `stat` outlives the call.
    let found = unsafe {
        libc::fstatat(
            directory.as_raw_fd(),
            name.as_ptr(),
            &mut stat,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if found != 0 {
        return Err(std::io::Error::last_os_error());
    }

    Ok(stat)
}

/// Opens a directory without following a symlink.
#[cfg(unix)]
pub(super) fn open_directory_path(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::fd::FromRawFd as _;
    use std::os::unix::ffi::OsStrExt as _;

    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("the path contains a NUL byte: {}", path.display()),
        )
    })?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `name` is NUL-terminated; a successful return is a fresh
    // descriptor this function owns.
    let fd = unsafe { libc::open(name.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh descriptor from `open` and is owned here.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Opens a Windows directory without following a reparse point.
#[cfg(windows)]
pub(super) fn open_directory_path(path: &Path) -> std::io::Result<std::fs::File> {
    win::open_directory_path(path)
}

/// Opens a directory without following a symlink, on a system without them.
#[cfg(not(any(unix, windows)))]
pub(super) fn open_directory_path(_path: &Path) -> std::io::Result<std::fs::File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "a real Computer runs only on Unix",
    ))
}

/// Opens one folder writes may reach and names it by its lexical path.
///
/// Every component is opened from `/` without following a symlink and must be a
/// directory, so a grant that is or became a link (or sits below one) opens
/// nothing and authorizes nothing: the link's target is never a write root. A
/// path that fails to open is skipped by the caller. The descriptors name the
/// opened directories, so a rename after the open cannot make the root name
/// something else.
#[cfg(unix)]
pub(super) fn open_write_root(directory: &str) -> std::io::Result<(PathBuf, std::fs::File)> {
    #[cfg(not(target_os = "macos"))]
    use std::os::fd::AsRawFd as _;

    let path = normalize_path(Path::new(directory));
    if !path.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("a write root must be an absolute folder: {directory}"),
        ));
    }
    let mut file = open_directory_path(Path::new("/"))?;
    let mut components = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .peekable();
    while let Some(name) = components.next() {
        // A component on the way to the granted folder only has to be
        // traversable, as in a plain path lookup; the folder itself is opened
        // as a readable directory. Neither follows a symlink.
        file = if components.peek().is_some() {
            open_traversal_at(&file, name)?
        } else {
            open_directory_at(&file, name)?
        };
    }
    // The shell moves the Bot's folder descriptor to a fixed one-digit number,
    // and a sealed skill script uses another. A root that landed there is
    // moved to another descriptor so the mounts can never name each other.
    #[cfg(target_os = "linux")]
    while matches!(file.as_raw_fd(), super::MOUNT_FD | super::SCRIPT_FD) {
        file = file.try_clone()?;
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    while file.as_raw_fd() == super::MOUNT_FD {
        file = file.try_clone()?;
    }

    // Case-insensitive APFS can open a different spelling of a hidden root.
    #[cfg(target_os = "macos")]
    let path = opened_path(&file)?;
    Ok((path, file))
}

/// Returns whether an open failed because a component is a symlink.
#[cfg(unix)]
pub(super) fn is_symlink_error(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(libc::ELOOP)
}

/// A system without descriptor-relative opens has no symlink error to name.
#[cfg(not(unix))]
pub(super) fn is_symlink_error(_error: &std::io::Error) -> bool {
    false
}

/// Opens a Windows write root through verified directory handles.
#[cfg(windows)]
pub(super) fn open_write_root(directory: &str) -> std::io::Result<(PathBuf, std::fs::File)> {
    win::open_write_root(directory)
}

/// A real Computer runs only on Unix, where a write root can be a descriptor.
#[cfg(not(any(unix, windows)))]
pub(super) fn open_write_root(_directory: &str) -> std::io::Result<(PathBuf, std::fs::File)> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "a real Computer runs only on Unix",
    ))
}

/// Writes bytes to a relative path inside the Bot's folder descriptor without
/// following a symlink, writing a hard link, or opening a special file.
///
/// Every component is opened with `O_NOFOLLOW` relative to the descriptor of
/// its parent, so a shell that swaps in a symlink between two tool calls
/// cannot move the write out of the folder and there is no check-then-open
/// window. The target is opened without `O_TRUNC`, checked with `fstat` — it
/// must be a regular file with one link — and only then truncated and written.
/// `mode` is the mode the written file keeps, or `None` for the private one a
/// plain tool write has.
#[cfg(unix)]
fn write_machine_file(
    folder: &std::fs::File,
    input: &str,
    bytes: &[u8],
    mode: Option<u32>,
    validate: &dyn Fn(&Path) -> Result<(), ByteError>,
) -> Result<(), ByteError> {
    use std::io::Write as _;
    use std::os::unix::fs::MetadataExt as _;

    let (shown, mut components) = write_components(input).map_err(ByteError::Failed)?;
    let Some(last) = components.pop() else {
        return Err(ByteError::Failed(format!(
            "the path does not name a file: {shown}"
        )));
    };
    let mut directory = folder
        .try_clone()
        .map_err(|error| ByteError::Failed(format!("cannot use the Bot's folder: {error}")))?;
    // Judge every opened descriptor by its resolved path, on every Unix. A
    // write through a grant must not reach a hidden, denied, or protected path,
    // and a case-insensitive file system must not open one spelling and pass a
    // check on another. The check runs after the open so a swap between the
    // two cannot widen it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let verify = |file: &std::fs::File| {
        validate(
            &opened_path(file)
                .map_err(|error| ByteError::Failed(format!("cannot verify {shown}: {error}")))?,
        )
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    verify(&directory)?;
    for name in components {
        directory = open_or_create_directory(&directory, &name, &shown)?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        verify(&directory)?;
    }
    let mut file = open_target_file(&directory, &last, &shown, mode)?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    verify(&file)?;
    let metadata = file
        .metadata()
        .map_err(|error| ByteError::Failed(format!("cannot write {shown}: {error}")))?;
    if !metadata.is_file() {
        return Err(ByteError::Failed(format!("{shown} is not a regular file")));
    }
    if metadata.nlink() > 1 {
        return Err(ByteError::Failed(format!(
            "the path is a hard link, which is not written through: {shown}"
        )));
    }
    if let Some(mode) = mode {
        set_descriptor_mode(&file, mode, &shown)?;
    }
    file.set_len(0)
        .and_then(|()| file.write_all(bytes))
        .map_err(|error| ByteError::Failed(format!("cannot write {shown}: {error}")))
}

/// Writes bytes through a Windows machine folder handle.
#[cfg(windows)]
fn write_machine_file(
    folder: &std::fs::File,
    input: &str,
    bytes: &[u8],
    mode: Option<u32>,
    validate: &dyn Fn(&Path) -> Result<(), ByteError>,
) -> Result<(), ByteError> {
    win::write_machine_file(folder, input, bytes, mode, validate)
}

/// Writes bytes to a relative path inside a real machine's folder on a
/// platform without machine-file handles.
#[cfg(not(any(unix, windows)))]
fn write_machine_file(
    _folder: &std::fs::File,
    _input: &str,
    _bytes: &[u8],
    _mode: Option<u32>,
    _validate: &dyn Fn(&Path) -> Result<(), ByteError>,
) -> Result<(), ByteError> {
    Err(ByteError::Failed(
        "a real Computer writes only on Unix".to_owned(),
    ))
}

/// Makes one opened file the mode its writer asked for.
///
/// The mode belongs to the descriptor, not to a path: a name swapped in after
/// the write must not turn the chmod into one on another file.
#[cfg(unix)]
fn set_descriptor_mode(file: &std::fs::File, mode: u32, shown: &str) -> Result<(), ByteError> {
    use std::os::fd::AsRawFd as _;

    // SAFETY: `file` is an owned descriptor and `fchmod` changes only its
    // mode.
    if unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) } != 0 {
        return Err(ByteError::Failed(format!(
            "cannot write {shown}: {}",
            std::io::Error::last_os_error()
        )));
    }

    Ok(())
}

/// Applies the mode one written file keeps on a platform with no descriptor
/// to change.
///
/// Unix changes the written descriptor's mode inside [`write_machine_file`],
/// before a name can be swapped. Windows has no execute bit, so only a POSIX
/// write asks for a mode; this fallback keeps no mode.
#[cfg(not(unix))]
fn set_file_mode(_path: &Path, _mode: u32) -> Result<(), ByteError> {
    Ok(())
}

/// Splits a real machine's write path into safe components.
///
/// A real Computer writes only through its folder, so an absolute path or a
/// `..` is refused before any descriptor is opened.
#[cfg(unix)]
fn write_components(input: &str) -> Result<(String, Vec<OsString>), String> {
    let shown = input.trim();
    if shown.is_empty() {
        return Err("the path is empty".to_owned());
    }
    let path = Path::new(shown);
    if path.is_absolute() {
        return Err(format!(
            "the path is absolute; a real Computer writes only inside the Bot's folder: {shown}"
        ));
    }
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => components.push(part.to_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "the path uses `..`, which a real Computer does not write through: {shown}"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "the path is absolute; a real Computer writes only inside the Bot's folder: {shown}"
                ));
            }
        }
    }
    if components.is_empty() {
        return Err(format!("the path does not name a file: {shown}"));
    }

    Ok((shown.to_owned(), components))
}

#[cfg(unix)]
fn c_name(name: &std::ffi::OsStr) -> Result<std::ffi::CString, String> {
    use std::os::unix::ffi::OsStrExt as _;

    std::ffi::CString::new(name.as_bytes())
        .map_err(|_| format!("the path contains a NUL byte: {}", name.to_string_lossy()))
}

/// Opens one intermediate directory of a write root without following a
/// symlink.
///
/// On Linux this uses `O_PATH`: the component is only traversed, never read, so
/// a granted folder below an execute-only ancestor still opens as it did with a
/// plain path lookup. Other Unix systems open it as a directory instead.
#[cfg(target_os = "linux")]
fn open_traversal_at(
    parent: &std::fs::File,
    name: &std::ffi::OsStr,
) -> std::io::Result<std::fs::File> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};

    let name = c_name(name)
        .map_err(|message| std::io::Error::new(std::io::ErrorKind::InvalidInput, message))?;
    let flags = libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `parent` is a live directory descriptor and `name` is
    // NUL-terminated; a successful return is a fresh descriptor this function
    // owns.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh descriptor from `openat` and is owned here.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Opens one intermediate directory of a write root without following a
/// symlink, on a Unix without `O_PATH`.
#[cfg(all(unix, not(target_os = "linux")))]
fn open_traversal_at(
    parent: &std::fs::File,
    name: &std::ffi::OsStr,
) -> std::io::Result<std::fs::File> {
    open_directory_at(parent, name)
}

/// Opens one subdirectory of `parent` without following a symlink.
#[cfg(unix)]
fn open_directory_at(
    parent: &std::fs::File,
    name: &std::ffi::OsStr,
) -> std::io::Result<std::fs::File> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};

    let name = c_name(name)
        .map_err(|message| std::io::Error::new(std::io::ErrorKind::InvalidInput, message))?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `parent` is a live directory descriptor and `name` is
    // NUL-terminated; a successful return is a fresh descriptor this function
    // owns.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh descriptor from `openat` and is owned here.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Opens one subdirectory of `parent`, creating it when absent.
#[cfg(unix)]
fn open_or_create_directory(
    parent: &std::fs::File,
    name: &std::ffi::OsStr,
    shown: &str,
) -> Result<std::fs::File, ByteError> {
    use std::os::fd::AsRawFd as _;

    match open_directory_at(parent, name) {
        Ok(directory) => Ok(directory),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let name_c = c_name(name).map_err(ByteError::Failed)?;
            // SAFETY: `parent` is a live directory descriptor and `name_c` is
            // NUL-terminated; `mkdirat` takes no ownership of it.
            let created = unsafe { libc::mkdirat(parent.as_raw_fd(), name_c.as_ptr(), 0o755) };
            if created != 0 {
                let error = std::io::Error::last_os_error();
                // Another writer may have created it between open and mkdir.
                if error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(ByteError::Failed(format!(
                        "cannot create {} in the Bot's folder: {error}",
                        name.to_string_lossy()
                    )));
                }
            }
            open_directory_at(parent, name)
                .map_err(|error| directory_error(parent, name, shown, &error))
        }
        Err(error) => Err(directory_error(parent, name, shown, &error)),
    }
}

/// Returns whether one directory entry is a symlink, without following it.
#[cfg(unix)]
fn is_symlink_at(parent: &std::fs::File, name: &std::ffi::OsStr) -> bool {
    use std::os::fd::AsRawFd as _;

    let Ok(name) = c_name(name) else {
        return false;
    };
    // SAFETY: `parent` is a live directory descriptor, `name` is
    // NUL-terminated, and `stat` is a plain C structure owned here.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: the pointers above outlive the call and name a live descriptor
    // and a NUL-terminated path.
    let found = unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            &mut stat,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };

    found == 0 && (stat.st_mode & libc::S_IFMT) == libc::S_IFLNK
}

#[cfg(unix)]
fn directory_error(
    parent: &std::fs::File,
    name: &std::ffi::OsStr,
    shown: &str,
    error: &std::io::Error,
) -> ByteError {
    match error.raw_os_error() {
        Some(libc::ELOOP) => ByteError::Failed(format!(
            "the path uses a symlink, which is not written through: {shown}"
        )),
        // A symlink opened with `O_DIRECTORY | O_NOFOLLOW` is not a directory,
        // and either error may name it; the message says symlink for both.
        Some(libc::ENOTDIR) if is_symlink_at(parent, name) => ByteError::Failed(format!(
            "the path uses a symlink, which is not written through: {shown}"
        )),
        Some(libc::ENOTDIR) => ByteError::Failed(format!(
            "cannot write {shown}: {} is not a directory",
            name.to_string_lossy()
        )),
        _ => ByteError::Failed(format!("cannot write {shown}: {error}")),
    }
}

/// Opens the file a write ends at, without following a symlink, without
/// blocking on a FIFO, and without truncating it yet.
///
/// `mode` is the mode a newly created file keeps, or `None` for the private
/// one a plain tool write has.
#[cfg(unix)]
fn open_target_file(
    parent: &std::fs::File,
    name: &std::ffi::OsStr,
    shown: &str,
    mode: Option<u32>,
) -> Result<std::fs::File, ByteError> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};

    // Refuse a special file before opening it: a write end of a FIFO would
    // otherwise wait for a reader, and opening a device can have effects.
    match fstatat(parent, name) {
        Ok(metadata) => match metadata.st_mode & libc::S_IFMT {
            libc::S_IFREG => {}
            libc::S_IFLNK => {
                return Err(ByteError::Failed(format!(
                    "the path uses a symlink, which is not written through: {shown}"
                )));
            }
            libc::S_IFDIR => {
                return Err(ByteError::Failed(format!(
                    "the path is a directory, not a file: {shown}"
                )));
            }
            _ => {
                return Err(ByteError::Failed(format!("{shown} is not a regular file")));
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {}
    }
    let name = c_name(name).map_err(ByteError::Failed)?;
    // openat takes this through C varargs (Darwin's 16-bit mode_t is promoted).
    let creation = mode.unwrap_or(super::FILE_MODE);
    let flags =
        libc::O_WRONLY | libc::O_CREAT | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `parent` is a live directory descriptor and `name` is
    // NUL-terminated; a successful return is a fresh descriptor owned here.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags, creation) };
    if fd >= 0 {
        // SAFETY: `fd` is a fresh descriptor from `openat` and is owned here.
        return Ok(unsafe { std::fs::File::from_raw_fd(fd) });
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ELOOP) => Err(ByteError::Failed(format!(
            "the path uses a symlink, which is not written through: {shown}"
        ))),
        Some(libc::EISDIR) => Err(ByteError::Failed(format!(
            "the path is a directory, not a file: {shown}"
        ))),
        // A FIFO with no reader refuses a non-blocking write this way.
        Some(libc::ENXIO) => Err(ByteError::Failed(format!("{shown} is not a regular file"))),
        _ => Err(ByteError::Failed(format!("cannot write {shown}: {error}"))),
    }
}

/// Reads the head and the tail of an opened file, which the caller already
/// checked against the hidden roots.
fn read_head_and_tail(
    file: &mut std::fs::File,
    length: u64,
    bytes: &mut Vec<u8>,
) -> std::io::Result<Option<Vec<u8>>> {
    let head = HEAD_BYTES.min(length as usize);
    bytes.resize(head, 0);
    file.read_exact(bytes)?;
    let tail = TAIL_BYTES.min(length as usize - head);
    let mut tail_bytes = vec![0_u8; tail];
    file.seek(SeekFrom::End(-(tail as i64)))?;
    file.read_exact(&mut tail_bytes)?;

    Ok(Some(tail_bytes))
}

fn join_head_and_tail(head: &[u8], tail: &[u8], length: u64) -> ToolOutput {
    let omitted = length
        .saturating_sub(head.len() as u64)
        .saturating_sub(tail.len() as u64);
    let mut text = String::from_utf8_lossy(head).into_owned();
    text.push_str(&format!("\n[... {omitted} bytes omitted ...]\n"));
    text.push_str(&String::from_utf8_lossy(tail));

    ToolOutput {
        text,
        truncated: true,
        omitted_bytes: omitted,
        shell: None,
    }
}

#[cfg(test)]
mod tests {
    use super::{PathStyle, relative_components, requested_input};
    use std::path::{Path, PathBuf};

    #[test]
    fn file_arguments_share_the_spaces_path_style_boundary() {
        assert_eq!(
            requested_input("c:/Work//Repo/./notes.txt", PathStyle::Windows).as_deref(),
            Ok(r"C:\Work\Repo\notes.txt")
        );
        assert_eq!(
            requested_input("  /data//work/./notes.txt  ", PathStyle::Posix).as_deref(),
            Ok("/data/work/notes.txt")
        );
        for refused in [
            r" C:\Work\notes.txt",
            r"C:\Work\notes.txt ",
            r"C:\Work\notes.txt.",
            r"\\server\share\notes.txt",
            r"\\.\C:\Work\notes.txt",
            r"C:Work\notes.txt",
            r"C:\Work\..\notes.txt",
        ] {
            assert!(
                requested_input(refused, PathStyle::Windows).is_err(),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn a_case_insensitive_file_system_matches_a_root_component_by_component() {
        // macOS APFS and Windows NTFS spell `~/.SSH` and `~/.ssh` as one
        // directory, so a prefix check must fold ASCII case and still require
        // a component boundary.
        let root = Path::new("/Users/alice/.ssh");
        let path = Path::new("/Users/alice/.SSH/id_ed25519");
        assert_eq!(
            relative_components(path, root, true),
            Some(PathBuf::from("id_ed25519"))
        );
        assert_eq!(
            relative_components(path, root, false),
            None,
            "a case-sensitive file system keeps the two spellings apart"
        );
        assert_eq!(
            relative_components(Path::new("/Users/alice/.ssh-not"), root, true),
            None,
            "a component boundary is still required"
        );
        assert_eq!(
            relative_components(
                Path::new("/Users/alice/.ssh/../.ssh/id_ed25519"),
                root,
                true
            ),
            None,
            "a parent component is never a relative path below the root"
        );
    }
}
