//! File-system actions and path fences for the in-process Computer runtime.
//!
//! This module owns file reads, writes, listings, byte transfers, and the
//! descriptor-relative operations that keep a managed workspace inside its
//! fence. A Local Computer executes natively as the machine user: its file
//! tools reach any place that user may reach and only refuse the Computer's
//! own configuration roots. [`LocalRuntime`] assembles the runtime and its
//! shell; this module is private so those rules have one implementation
//! without widening the crate's API.

// FFI: descriptor-relative workspace I/O (`openat`, `fdopendir`, `fstatat`,
// `mkdirat`, `fchmod`, and Win32 handle identity) requires OS syscall FFI.
#![allow(unsafe_code)]

use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use std::ffi::OsStr;
#[cfg(unix)]
use std::ffi::OsString;

use crate::action::{ActionResult, ByteError, ToolOutput};
use crate::output::{FileContent, MAX_READ_BYTES, render_file, truncate};
use neha::computer::{
    BINARY_SNIFF_BYTES, TextReadWindow, apply_text_edit, looks_binary, picture_format,
};
use neha::folder::{PathStyle, action_path_for, has_safe_components};

#[cfg(windows)]
use super::windows_fs as win;
use super::{LocalRuntime, MAX_WRITE_BYTES, Mode, RuntimeError};

pub(super) const MAX_LIST_ENTRIES: usize = 1000;
/// How many entries one Hosted Workspace scan may visit.
#[cfg(unix)]
pub(super) const MAX_SCAN_ENTRIES: usize = 10_000;
/// How many directories below the Hosted Workspace one scan may descend.
#[cfg(unix)]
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
    pub(super) fn resolve_managed(&self, input: &str) -> Result<PathBuf, String> {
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

    /// Resolves a read on a real machine: a relative path sits in the run's
    /// directory and an absolute path is the machine's own.
    pub(super) fn resolve_machine_read(&self, input: &str) -> Result<PathBuf, String> {
        Ok(normalize_path(&self.requested(input)?))
    }

    /// Resolves a read for this mode's rules.
    pub(super) fn resolve_read(&self, input: &str) -> Result<PathBuf, String> {
        match self.mode {
            Mode::Managed => self.resolve_managed(input),
            Mode::Machine => self.resolve_machine_read(input),
        }
    }

    /// Writes bytes to a path, following this mode's write rules.
    ///
    /// Returns the path to show a reader (relative to the write root). A
    /// managed workspace keeps its check-then-write path. A real machine
    /// writes natively as the machine user: symlinks, hard links, nested
    /// directories, and absolute paths all work, and only the Computer's own
    /// configuration roots are refused. `mode` is the mode the written file
    /// keeps, or `None` for the one a plain tool write has.
    pub(super) fn write_to_root(
        &self,
        input: &str,
        bytes: &[u8],
        mode: Option<u32>,
        append: bool,
    ) -> Result<String, ByteError> {
        match self.mode {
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
                    write_managed_file(
                        &root,
                        &relative.to_string_lossy(),
                        bytes,
                        mode,
                        append,
                        &|_| Ok(()),
                    )?;
                }
                #[cfg(not(unix))]
                {
                    use std::io::Write as _;

                    if let Some(parent) = path.parent()
                        && let Err(error) = std::fs::create_dir_all(parent)
                    {
                        return Err(ByteError::Failed(format!(
                            "cannot create {}: {error}",
                            parent.display()
                        )));
                    }
                    if append {
                        let mut file = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&path)
                            .map_err(|error| {
                                ByteError::Failed(format!(
                                    "cannot write {}: {error}",
                                    path.display()
                                ))
                            })?;
                        file.write_all(bytes).map_err(|error| {
                            ByteError::Failed(format!("cannot write {}: {error}", path.display()))
                        })?;
                    } else {
                        std::fs::write(&path, bytes).map_err(|error| {
                            ByteError::Failed(format!("cannot write {}: {error}", path.display()))
                        })?;
                    }
                    if let Some(mode) = mode {
                        set_file_mode(&path, mode)?;
                    }
                }

                Ok(self.relative(&path))
            }
            Mode::Machine => {
                use std::io::Write as _;

                let shown =
                    requested_input(input, runtime_path_style()).map_err(ByteError::Failed)?;
                let requested = Path::new(&shown);
                let target = if requested.is_absolute() {
                    normalize_path(requested)
                } else {
                    normalize_path(&self.base().join(requested))
                };
                let target = self
                    .machine_write_target(&target)
                    .map_err(ByteError::Failed)?;
                if let Some(parent) = target.parent()
                    && let Err(error) = std::fs::create_dir_all(parent)
                {
                    return Err(ByteError::Failed(format!(
                        "cannot create {}: {error}",
                        parent.display()
                    )));
                }
                if append {
                    let mut file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&target)
                        .map_err(|error| {
                            ByteError::Failed(format!("cannot write {}: {error}", target.display()))
                        })?;
                    file.write_all(bytes).map_err(|error| {
                        ByteError::Failed(format!("cannot write {}: {error}", target.display()))
                    })?;
                } else {
                    std::fs::write(&target, bytes).map_err(|error| {
                        ByteError::Failed(format!("cannot write {}: {error}", target.display()))
                    })?;
                }
                if let Some(mode) = mode {
                    set_file_mode(&target, mode)?;
                }
                Ok(shown)
            }
        }
    }

    /// Resolves a machine write target through every existing ancestor.
    ///
    /// A symlink, junction, or hard link on the way is followed, exactly as
    /// the machine user's own tools follow it. The resolved spelling is
    /// compared against the Computer's configuration roots, so a link cannot
    /// name one while looking like an ordinary path. A missing tail is
    /// appended to the deepest ancestor that resolves, which is where the
    /// write will create it.
    fn machine_write_target(&self, target: &Path) -> Result<PathBuf, String> {
        let resolved = resolve_machine_target(target)?;
        if self.is_hidden(&resolved) || self.is_denied(&resolved) {
            return Err(hidden_error(target.display()));
        }
        // A FIFO with no reader would make a native write wait forever, and a
        // device can have effects; a write tool writes ordinary files only.
        if let Ok(metadata) = std::fs::metadata(&resolved)
            && !metadata.is_file()
        {
            return Err(format!("{} is not a regular file", target.display()));
        }
        Ok(resolved)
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

    /// Whether a machine read names a hidden or denied target.
    ///
    /// The caller may name a file that does not exist yet, or a short-name
    /// spelling of an existing directory. Resolve the deepest existing
    /// ancestor before the open: otherwise the open reports NotFound before
    /// the opened-descriptor check can recognize the hidden root, and a
    /// Windows short-name spelling slips past the lexical check.
    pub(super) fn refuses_machine_path(&self, path: &Path) -> bool {
        if self.is_hidden(path) || self.is_denied(path) {
            return true;
        }
        resolve_machine_target(path)
            .is_ok_and(|resolved| self.is_hidden(&resolved) || self.is_denied(&resolved))
    }

    /// Returns whether a path is denied for the file tools.
    pub(super) fn is_denied(&self, path: &Path) -> bool {
        self.denied.iter().any(|denied| {
            path_within(path, denied)
                // A denied root can be an ancestor of this Bot's own folder
                // (for example NEHA_HOME containing the Workspace). The Bot's
                // folder and the paths below it stay usable when the folder is
                // a strict descendant of the denied root; a Workspace that is
                // the denied root itself gets no exemption. Every other path
                // under that root remains denied. A denied root inside the
                // Bot's folder is unaffected.
                && !(path_within(&self.root, denied)
                    && !same_path(&self.root, denied)
                    && path_within(path, &self.root))
        })
    }

    /// Whether a directory listing must hide one child.
    ///
    /// The Computer's own configuration is invisible to every file tool: a
    /// Local Bot sees the rest of the machine as its user does, but the
    /// channel credential and the Space's record are not the model's to read
    /// or overwrite.
    pub(super) fn hides_listed_child(&self, child: &Path) -> bool {
        self.is_hidden(child) || self.is_denied(child)
    }

    /// Opens a file whose bytes this runtime may read.
    ///
    /// A managed read is an ordinary descriptor walk. A real-machine read
    /// follows a symlink, as the machine user's tools do, and refuses the
    /// Computer's own configuration by the opened descriptor's real path.
    pub(super) fn open_read(
        &self,
        path: &Path,
    ) -> Result<(std::fs::File, std::fs::Metadata), String> {
        match self.mode {
            Mode::Managed => self.open_managed_read(path),
            Mode::Machine => self.open_machine_read(path),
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

    /// A native real-machine read of one opened regular file.
    ///
    /// The open follows a symlink, as the machine user's own tools do. The
    /// hidden check still sees through it, because it reads the opened
    /// descriptor's real path. The open is non-blocking and the descriptor
    /// must hold a regular file, so a FIFO or a device is refused instead of
    /// waited on.
    #[cfg(unix)]
    fn open_machine_read(&self, path: &Path) -> Result<(std::fs::File, std::fs::Metadata), String> {
        use std::os::fd::FromRawFd as _;

        let shown = self.relative(path);
        if self.refuses_machine_path(path) {
            return Err(hidden_error(&shown));
        }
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
        self.refuse_machine_read(&file, path)?;

        Ok((file, metadata))
    }

    /// Opens a Windows machine file through its handle.
    #[cfg(windows)]
    fn open_machine_read(&self, path: &Path) -> Result<(std::fs::File, std::fs::Metadata), String> {
        if self.refuses_machine_path(path) {
            return Err(hidden_error(self.relative(path)));
        }
        let (file, metadata) = win::open_machine_read(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        self.refuse_machine_read(&file, path)?;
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

    /// Refuses an opened file or directory under the Computer's own
    /// configuration.
    ///
    /// The opened descriptor's real path is what counts, not the path the
    /// caller typed: a symlink inside the Bot's folder cannot aim at the
    /// channel credential and have the check miss, and the comparison uses the
    /// resolved spelling so a case-insensitive file system cannot open one
    /// spelling and pass a check on another.
    fn refuse_machine_read(&self, opened: &std::fs::File, path: &Path) -> Result<(), String> {
        let shown = path.display();
        let real = opened_path(opened)
            .map_err(|error| format!("cannot verify what {shown} names: {error}"))?;
        #[cfg(target_os = "linux")]
        let real = without_deleted_suffix(real);
        if self.is_hidden(&real) || self.is_denied(&real) {
            return Err(hidden_error(shown));
        }
        Ok(())
    }

    /// The stable workspace-fence prefix plus the path the Bot asked for.
    fn workspace_escape(input: &str) -> String {
        format!("the path escapes the workspace: {input}")
    }

    pub(super) async fn read_file(
        &self,
        path: &str,
        offset: Option<u32>,
        limit: Option<u32>,
    ) -> ActionResult {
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
        let shown = self.relative(&path);
        let display_path = path.display().to_string();
        // Streaming file reads, binary sniffing, and image decoding run off
        // the Tokio worker so a large file or image cannot stall other tasks.
        let rendered = tokio::task::spawn_blocking({
            let shown = shown.clone();
            move || -> Result<FileContent, String> {
                let mut sniff = Vec::with_capacity(BINARY_SNIFF_BYTES.min(length as usize));
                let mut reached_eof = false;
                while sniff.len() < BINARY_SNIFF_BYTES {
                    let mut buf = [0_u8; 4096];
                    let need = (BINARY_SNIFF_BYTES - sniff.len()).min(buf.len());
                    match file.read(&mut buf[..need]) {
                        Ok(0) => {
                            reached_eof = true;
                            break;
                        }
                        Ok(n) => sniff.extend_from_slice(&buf[..n]),
                        Err(error) => {
                            return Err(format!("cannot read {display_path}: {error}"));
                        }
                    }
                }
                if picture_format(&sniff).is_some() {
                    if length > MAX_READ_BYTES as u64 {
                        return Err(format!(
                            "the image is larger than the {MAX_READ_BYTES}-byte read limit: {shown}"
                        ));
                    }
                    if !reached_eof {
                        let remaining = (MAX_READ_BYTES - sniff.len()) as u64 + 1;
                        if let Err(error) = (&mut file).take(remaining).read_to_end(&mut sniff) {
                            return Err(format!("cannot read {display_path}: {error}"));
                        }
                        if sniff.len() > MAX_READ_BYTES {
                            return Err(format!(
                                "the image is larger than the {MAX_READ_BYTES}-byte read limit: {shown}"
                            ));
                        }
                    }
                    return render_file(&sniff, None, length, &shown);
                }
                if looks_binary(&sniff) {
                    return Err(format!(
                        "cannot read {shown} as text: binary file ({length} bytes); use a script or tool to inspect it"
                    ));
                }

                let mut window = TextReadWindow::new(offset, limit);
                window.push_bytes(&sniff);
                if !reached_eof && !window.should_stop() {
                    let mut buf = vec![0_u8; 64 * 1024];
                    loop {
                        if window.should_stop() {
                            break;
                        }
                        match file.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => window.push_bytes(&buf[..n]),
                            Err(error) => {
                                return Err(format!("cannot read {display_path}: {error}"));
                            }
                        }
                    }
                }
                window.finish(&shown).map(FileContent::Text)
            }
        })
        .await;
        let rendered = match rendered {
            Ok(rendered) => rendered,
            Err(error) => return ActionResult::failed(format!("cannot render {shown}: {error}")),
        };
        match rendered {
            Ok(FileContent::Picture { picture, text }) => {
                self.keep_picture(picture);
                ActionResult::succeeded(ToolOutput::full(text))
            }
            Ok(FileContent::Text(output)) => ActionResult::succeeded(output),
            Err(error) => ActionResult::failed(error),
        }
    }

    pub(super) fn write_file(&self, path: &str, content: &str, append: bool) -> ActionResult {
        if content.len() > MAX_WRITE_BYTES {
            return ActionResult::failed(format!(
                "the content is larger than {MAX_WRITE_BYTES} bytes"
            ));
        }
        match self.write_to_root(path, content.as_bytes(), None, append) {
            Ok(shown) => {
                let verb = if append { "appended" } else { "wrote" };
                ActionResult::succeeded(ToolOutput::full(format!(
                    "{verb} {} bytes to {shown}",
                    content.len()
                )))
            }
            Err(error) => ActionResult::failed(error.to_string()),
        }
    }

    pub(super) async fn edit_file(
        &self,
        path: &str,
        old_string: &str,
        new_string: &str,
        replace_all: bool,
    ) -> ActionResult {
        if old_string.is_empty() {
            return ActionResult::failed("old_string must not be empty");
        }
        if old_string == new_string {
            return ActionResult::failed("old_string and new_string must differ");
        }
        if old_string.len() > MAX_WRITE_BYTES {
            return ActionResult::failed(format!(
                "old_string is larger than {MAX_WRITE_BYTES} bytes"
            ));
        }
        if new_string.len() > MAX_WRITE_BYTES {
            return ActionResult::failed(format!(
                "new_string is larger than {MAX_WRITE_BYTES} bytes"
            ));
        }
        let handle = self.read_handle();
        let path = path.to_owned();
        let old_string = old_string.to_owned();
        let new_string = new_string.to_owned();
        // File reading, literal replacement, and write-back run off the Tokio
        // worker so editing up to 8 MiB files never stalls async tasks.
        let outcome = tokio::task::spawn_blocking(move || -> ActionResult {
            let resolved = match handle.resolve_read(&path) {
                Ok(resolved) => resolved,
                Err(error) => return ActionResult::failed(error),
            };
            let (file, metadata) = match handle.open_read(&resolved) {
                Ok(opened) => opened,
                Err(error) => return ActionResult::failed(error),
            };
            let shown = handle.relative(&resolved);
            if !metadata.is_file() {
                return ActionResult::failed(format!("{shown} is not a file"));
            }
            if metadata.len() > MAX_READ_BYTES as u64 {
                return ActionResult::failed(format!(
                    "the file is larger than {MAX_READ_BYTES} bytes"
                ));
            }
            let fingerprint = FileFingerprint::from_metadata(&metadata);
            let bytes = match read_file_bounded(file, MAX_READ_BYTES as u64, &shown) {
                Ok(bytes) => bytes,
                Err(error) => return ActionResult::failed(error.to_string()),
            };
            let edited =
                match apply_text_edit(&bytes, &shown, &old_string, &new_string, replace_all) {
                    Ok(edited) => edited,
                    Err(error) => return ActionResult::failed(error),
                };
            match handle.replace_edited_file(
                &path,
                edited.updated.as_bytes(),
                fingerprint,
                &metadata,
            ) {
                Ok(written_shown) => {
                    ActionResult::succeeded(ToolOutput::full(edited.confirmation(&written_shown)))
                }
                Err(error) => ActionResult::failed(error.to_string()),
            }
        })
        .await;
        match outcome {
            Ok(result) => result,
            Err(error) => ActionResult::failed(format!("cannot edit file: {error}")),
        }
    }

    pub(super) fn list_files(&self, path: &str) -> ActionResult {
        let path = match self.resolve_read(path) {
            Ok(path) => path,
            Err(error) => return ActionResult::failed(error),
        };
        let lines = match self.mode {
            Mode::Managed => match self.list_managed_directory(&path) {
                Ok(lines) => lines,
                Err(error) => return ActionResult::failed(error),
            },
            Mode::Machine => match self.list_machine_directory(&path) {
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

    /// Lists one directory of a real machine natively.
    ///
    /// The directory is resolved first, so a symlink or junction is followed
    /// as the machine user's own tools follow it, and the Computer's own
    /// configuration is refused by the resolved spelling.
    fn list_machine_directory(&self, path: &Path) -> Result<Vec<String>, String> {
        let shown = self.relative(path);
        if self.is_hidden(path) || self.is_denied(path) {
            return Err(hidden_error(&shown));
        }
        let resolved =
            std::fs::canonicalize(path).map_err(|error| format!("cannot list {shown}: {error}"))?;
        let resolved = normalize_dos_path(&resolved);
        if self.is_hidden(&resolved) || self.is_denied(&resolved) {
            return Err(hidden_error(&shown));
        }
        if !std::fs::metadata(&resolved).is_ok_and(|metadata| metadata.is_dir()) {
            return Err(format!("{shown} is not a directory"));
        }
        std::fs::read_dir(&resolved)
            .map(|entries| {
                list_entries(entries, &resolved, &|child| self.hides_listed_child(child))
            })
            .map_err(|error| format!("cannot list {shown}: {error}"))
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
            if metadata.len() > neha::file::MAX_TRANSFER_BYTES {
                return Err(ByteError::Failed(format!(
                    "the file is larger than {} bytes",
                    neha::file::MAX_TRANSFER_BYTES
                )));
            }
            read_file_bounded(
                file,
                neha::file::MAX_TRANSFER_BYTES,
                &path.display().to_string(),
            )
        }
    }

    /// Replaces an edited file atomically when safe, verifying its read-time
    /// fingerprint right before committing so concurrent edits or deletions are
    /// never silently overwritten or recreated.
    fn replace_edited_file(
        &self,
        input: &str,
        bytes: &[u8],
        expected: FileFingerprint,
        original_metadata: &std::fs::Metadata,
    ) -> Result<String, ByteError> {
        match self.mode {
            Mode::Managed => {
                let path = self.resolve_managed(input).map_err(ByteError::Failed)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt as _;

                    let relative = path
                        .strip_prefix(&self.root)
                        .map_err(|_| ByteError::Failed(Self::workspace_escape(input)))?;
                    let root = std::fs::File::open(&self.root).map_err(|error| {
                        ByteError::Failed(format!("cannot open {}: {error}", self.root.display()))
                    })?;
                    replace_managed_file(
                        &root,
                        &relative.to_string_lossy(),
                        bytes,
                        expected,
                        original_metadata.mode() & 0o777,
                        &|_| Ok(()),
                    )?;
                }
                #[cfg(not(unix))]
                {
                    let _ = original_metadata;
                    replace_path_with_fallback(&path, &self.relative(&path), bytes, expected)?;
                }
                Ok(self.relative(&path))
            }
            Mode::Machine => {
                let shown =
                    requested_input(input, runtime_path_style()).map_err(ByteError::Failed)?;
                let requested = Path::new(&shown);
                let target = if requested.is_absolute() {
                    normalize_path(requested)
                } else {
                    normalize_path(&self.base().join(requested))
                };
                let target = self
                    .machine_write_target(&target)
                    .map_err(ByteError::Failed)?;
                #[cfg(unix)]
                {
                    replace_machine_unix(&target, &shown, bytes, expected, original_metadata)?;
                }
                #[cfg(not(unix))]
                {
                    let _ = original_metadata;
                    replace_path_with_fallback(&target, &shown, bytes, expected)?;
                }
                Ok(shown)
            }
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
            if bytes.len() as u64 > neha::file::MAX_TRANSFER_BYTES {
                return Err(ByteError::Failed(format!(
                    "the content is larger than {} bytes",
                    neha::file::MAX_TRANSFER_BYTES
                )));
            }
            self.write_to_root(&path, &bytes, None, false)
                .map(|_shown| ())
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

/// Resolves one machine path through every existing ancestor.
///
/// A symlink, junction, or hard link on the way is followed. The deepest
/// ancestor that resolves contributes its real spelling, and the components
/// that do not exist yet are appended to it; that is where a write creates
/// them, and comparing that spelling is what keeps the Computer's own
/// configuration out of reach.
fn resolve_machine_target(target: &Path) -> Result<PathBuf, String> {
    let mut current = target.to_path_buf();
    let mut missing = Vec::new();
    loop {
        match std::fs::canonicalize(&current) {
            Ok(resolved) => {
                let mut resolved = resolved;
                for component in missing.iter().rev() {
                    resolved.push(component);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A final component that is a dangling symlink or junction
                // would send the write to a target nobody named; refuse it
                // instead of treating the link's own name as an ordinary
                // file. A junction is a reparse point whose file type is not
                // reported as a symlink.
                if std::fs::symlink_metadata(&current).is_ok_and(|metadata| {
                    metadata.file_type().is_symlink() || is_reparse_point(&metadata)
                }) {
                    return Err(format!(
                        "the path is a symlink that points nowhere: {}",
                        target.display()
                    ));
                }
                let Some(name) = current.file_name().map(OsStr::to_os_string) else {
                    return Err(format!(
                        "cannot resolve {}: no existing parent directory",
                        target.display()
                    ));
                };
                missing.push(name);
                let Some(parent) = current.parent() else {
                    return Err(format!(
                        "cannot resolve {}: no existing parent directory",
                        target.display()
                    ));
                };
                current = parent.to_path_buf();
            }
            Err(error) => {
                return Err(format!("cannot resolve {}: {error}", target.display()));
            }
        }
    }
}

/// Windows reparse points, including junctions, are not followed by the
/// managed file tools. The attribute check also covers a link without a
/// recognisable symlink tag.
#[cfg(windows)]
pub(super) fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    metadata.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
pub(super) fn is_reparse_point(_metadata: &std::fs::Metadata) -> bool {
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

/// Normalizes `.` and `..` without touching the file system; an absolute path
/// stops at `/`.
pub(super) fn normalize_path(path: &Path) -> PathBuf {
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
        let path = normalize_dos_path(path);
        let root = normalize_dos_path(root);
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

/// Converts a verbatim Windows path to the DOS spelling used by path
/// comparisons.
///
/// `std::fs::canonicalize` returns `\\?\C:\...` on Windows while a configured
/// home (`USERPROFILE`) is an ordinary `C:\...` path. The prefix is lexical, so
/// folding it on every platform lets a Unix test exercise the Windows spelling;
/// a real POSIX path has no such prefix and passes through unchanged.
pub(crate) fn normalize_dos_path(path: &Path) -> PathBuf {
    let path = path.to_string_lossy();
    if let Some(unc) = path.strip_prefix("\\\\?\\UNC\\") {
        PathBuf::from(format!("\\\\{unc}"))
    } else if let Some(stripped) = path.strip_prefix("\\\\?\\") {
        PathBuf::from(stripped)
    } else {
        path.into_owned().into()
    }
}

/// Returns whether two paths name the same object under the platform's rules.
pub(super) fn same_path(left: &Path, right: &Path) -> bool {
    relative_to(left, right).is_some_and(|relative| relative.as_os_str().is_empty())
}

/// Returns whether one directory component of a Windows Workspace path is
/// acceptable to the verified walk.
///
/// The final Workspace directory must be an ordinary directory. A junction or
/// other reparse point on the way may be followed when the caller allows it
/// (OneDrive, a Dev Drive mount); a non-directory is always refused.
#[cfg(any(windows, test))]
pub(super) fn directory_component_allowed(
    reparse: bool,
    is_dir: bool,
    is_final: bool,
    allow_reparse_ancestors: bool,
) -> bool {
    if reparse {
        allow_reparse_ancestors && !is_final
    } else {
        is_dir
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

/// Renders the entries of a directory, one per line.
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
        "{problem}; clean {} and start again (the default is ~/.neha/local/<bot-folder>)",
        folder_path.display()
    ))
}

/// Scans a Hosted Bot's Workspace once, refusing links and special files.
///
/// The scan is bounded: at most [`MAX_SCAN_ENTRIES`] entries and
/// [`MAX_SCAN_DEPTH`] directories below the folder. A folder beyond either
/// bound is refused rather than trusted. Only a Hosted Workspace is scanned:
/// a Local Computer runs natively and scans nothing.
#[cfg(unix)]
pub(super) fn scan_bot_folder(
    folder: &std::fs::File,
    folder_path: &Path,
) -> Result<(), RuntimeError> {
    let mut budget = MAX_SCAN_ENTRIES;
    scan_directory(folder, folder_path, Path::new(""), 0, &mut budget)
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
                let child_directory =
                    open_directory_at(directory, &name).map_err(RuntimeError::Io)?;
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

/// Opens a directory without following a symlink, on a system without them.
#[cfg(not(any(unix, windows)))]
pub(super) fn open_directory_path(_path: &Path) -> std::io::Result<std::fs::File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "a real Computer runs only on Unix",
    ))
}

/// Writes bytes to a relative path inside the managed workspace descriptor
/// without following a symlink, writing a hard link, or opening a special
/// file.
///
/// Every component is opened with `O_NOFOLLOW` relative to the descriptor of
/// its parent, so a shell that swaps in a symlink between two tool calls
/// cannot move the write out of the folder and there is no check-then-open
/// window. The target is opened without `O_TRUNC`, checked with `fstat` — it
/// must be a regular file with one link — and only then truncated and written.
/// `mode` is the mode the written file keeps, or `None` for the private one a
/// plain tool write has.
#[cfg(unix)]
fn write_managed_file(
    folder: &std::fs::File,
    input: &str,
    bytes: &[u8],
    mode: Option<u32>,
    append: bool,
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
    let mut file = open_target_file(&directory, &last, &shown, mode, append)?;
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
    let written = if append {
        file.write_all(bytes)
    } else {
        file.set_len(0).and_then(|()| file.write_all(bytes))
    };
    written.map_err(|error| ByteError::Failed(format!("cannot write {shown}: {error}")))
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
/// Unix changes the written descriptor's mode inside [`write_managed_file`],
/// before a name can be swapped. Windows has no execute bit, so only a POSIX
/// write asks for a mode; this fallback keeps no mode.
#[cfg(not(unix))]
fn set_file_mode(_path: &Path, _mode: u32) -> Result<(), ByteError> {
    Ok(())
}

/// Applies the mode one natively written file keeps.
#[cfg(unix)]
fn set_file_mode(path: &Path, mode: u32) -> Result<(), ByteError> {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).map_err(|error| {
        ByteError::Failed(format!("cannot set {}'s mode: {error}", path.display()))
    })
}

/// Error returned when an edited file changed or vanished between reading its
/// bytes and committing the replacement.
const EDIT_CONFLICT_ERROR: &str = "the file changed while editing; read it again and retry";

/// Metadata snapshot captured on the open read handle for TOCTOU detection in
/// `edit_file`.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileFingerprint {
    dev: u64,
    ino: u64,
    len: u64,
    mtime_sec: i64,
    mtime_nsec: i64,
}

#[cfg(unix)]
impl FileFingerprint {
    fn from_metadata(metadata: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt as _;

        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            len: metadata.len(),
            mtime_sec: metadata.mtime(),
            mtime_nsec: metadata.mtime_nsec(),
        }
    }

    #[allow(clippy::unnecessary_cast)]
    fn from_stat(stat: &libc::stat) -> Self {
        Self {
            dev: stat.st_dev as u64,
            ino: stat.st_ino as u64,
            len: stat.st_size.max(0) as u64,
            mtime_sec: stat.st_mtime as i64,
            mtime_nsec: stat.st_mtime_nsec as i64,
        }
    }
}

#[cfg(not(unix))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileFingerprint {
    len: u64,
    modified: Option<std::time::SystemTime>,
}

#[cfg(not(unix))]
impl FileFingerprint {
    fn from_metadata(metadata: &std::fs::Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        }
    }
}

/// Generates a unique same-directory temporary filename for atomic edits.
fn edit_temp_name() -> String {
    format!(".neha-edit-{}.tmp", neha::id::Id::new())
}

/// Removes a path-based temporary file on drop unless disarmed after rename.
struct TempPathGuard {
    path: PathBuf,
    armed: bool,
}

impl TempPathGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Removes a descriptor-relative temporary file on drop unless disarmed after
/// `renameat`.
#[cfg(unix)]
struct TempAtGuard<'a> {
    dir: &'a std::fs::File,
    name: std::ffi::CString,
    armed: bool,
}

#[cfg(unix)]
impl<'a> TempAtGuard<'a> {
    fn new(dir: &'a std::fs::File, name: std::ffi::CString) -> Self {
        Self {
            dir,
            name,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

#[cfg(unix)]
impl Drop for TempAtGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            use std::os::fd::AsRawFd as _;
            // SAFETY: `self.dir` is a live directory descriptor and `self.name`
            // is a NUL-terminated single filename component created in `dir`.
            unsafe {
                libc::unlinkat(self.dir.as_raw_fd(), self.name.as_ptr(), 0);
            }
        }
    }
}

/// Checks a descriptor-relative target in `Mode::Managed` for regular-file,
/// single-link, and fingerprint invariants.
#[cfg(unix)]
fn verify_managed_edit_target(
    directory: &std::fs::File,
    name: &OsStr,
    shown: &str,
    expected: FileFingerprint,
) -> Result<(), ByteError> {
    let stat = match fstatat(directory, name) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
        }
        Err(error) => return Err(ByteError::Failed(format!("cannot write {shown}: {error}"))),
    };
    match stat.st_mode & libc::S_IFMT {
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
    }
    if stat.st_nlink > 1 {
        return Err(ByteError::Failed(format!(
            "the path is a hard link, which is not written through: {shown}"
        )));
    }
    if FileFingerprint::from_stat(&stat) != expected {
        return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
    }
    Ok(())
}

/// Atomically replaces an existing managed workspace file via descriptor-
/// relative `openat` + `fchmod` + `fstatat` + `renameat`, keeping the path
/// fence 100% intact and rejecting concurrent modifications or deletions.
#[cfg(unix)]
fn replace_managed_file(
    folder: &std::fs::File,
    input: &str,
    bytes: &[u8],
    expected: FileFingerprint,
    mode: u32,
    validate: &dyn Fn(&Path) -> Result<(), ByteError>,
) -> Result<(), ByteError> {
    use std::io::Write as _;
    use std::os::fd::{AsRawFd as _, FromRawFd as _};

    let (shown, mut components) = write_components(input).map_err(ByteError::Failed)?;
    let Some(last) = components.pop() else {
        return Err(ByteError::Failed(format!(
            "the path does not name a file: {shown}"
        )));
    };
    let mut directory = folder
        .try_clone()
        .map_err(|error| ByteError::Failed(format!("cannot use the Bot's folder: {error}")))?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let verify = |file: &std::fs::File| {
        validate(
            &opened_path(file)
                .map_err(|error| ByteError::Failed(format!("cannot verify {shown}: {error}")))?,
        )
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = validate;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    verify(&directory)?;
    for name in components {
        directory = match open_directory_at(&directory, &name) {
            Ok(child) => child,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
            }
            Err(error) => return Err(directory_error(&directory, &name, &shown, &error)),
        };
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        verify(&directory)?;
    }

    verify_managed_edit_target(&directory, &last, &shown, expected)?;

    let tmp_name = edit_temp_name();
    let tmp_c = c_name(OsStr::new(&tmp_name)).map_err(ByteError::Failed)?;
    let last_c = c_name(&last).map_err(ByteError::Failed)?;
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `directory` is a live directory descriptor and `tmp_c` is
    // NUL-terminated; a non-negative return is a fresh descriptor owned here.
    let fd = unsafe { libc::openat(directory.as_raw_fd(), tmp_c.as_ptr(), flags, mode) };
    if fd < 0 {
        return Err(ByteError::Failed(format!(
            "cannot write {shown}: {}",
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: `fd` is a fresh descriptor returned by `openat` above.
    let mut tmp_file = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut guard = TempAtGuard::new(&directory, tmp_c);
    set_descriptor_mode(&tmp_file, mode, &shown)?;
    tmp_file
        .write_all(bytes)
        .map_err(|error| ByteError::Failed(format!("cannot write {shown}: {error}")))?;
    drop(tmp_file);

    verify_managed_edit_target(&directory, &last, &shown, expected)?;

    // SAFETY: `directory` is a live directory descriptor and both C strings
    // are valid single filename components inside `directory`.
    let renamed = unsafe {
        libc::renameat(
            directory.as_raw_fd(),
            guard.name.as_ptr(),
            directory.as_raw_fd(),
            last_c.as_ptr(),
        )
    };
    if renamed != 0 {
        return Err(ByteError::Failed(format!(
            "cannot write {shown}: {}",
            std::io::Error::last_os_error()
        )));
    }
    guard.disarm();
    Ok(())
}

/// Replaces a Unix `Mode::Machine` file atomically via sibling temp + `rename`
/// when single-linked and owned by the effective UID, falling back to an
/// in-place overwrite (without `O_CREAT`) for hardlinks, foreign-owned files,
/// or read-only parent directories.
#[cfg(unix)]
fn replace_machine_unix(
    target: &Path,
    shown: &str,
    bytes: &[u8],
    expected: FileFingerprint,
    original_metadata: &std::fs::Metadata,
) -> Result<(), ByteError> {
    use std::io::Write as _;
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};

    let current = match std::fs::metadata(target) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
        }
        Err(error) => return Err(ByteError::Failed(format!("cannot write {shown}: {error}"))),
    };
    if !current.is_file() {
        return Err(ByteError::Failed(format!("{shown} is not a regular file")));
    }
    if FileFingerprint::from_metadata(&current) != expected {
        return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
    }

    let mode = original_metadata.mode() & 0o777;
    // SAFETY: `geteuid` is always safe and has no preconditions.
    let euid = unsafe { libc::geteuid() };
    let can_atomic =
        original_metadata.nlink() == 1 && current.nlink() == 1 && original_metadata.uid() == euid;

    if can_atomic && let Some(parent) = target.parent() {
        let tmp_path = parent.join(edit_temp_name());
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp_path)
        {
            Ok(mut tmp_file) => {
                let mut guard = TempPathGuard::new(tmp_path.clone());
                set_descriptor_mode(&tmp_file, mode, shown)?;
                tmp_file
                    .write_all(bytes)
                    .map_err(|error| ByteError::Failed(format!("cannot write {shown}: {error}")))?;
                drop(tmp_file);

                let after = match std::fs::metadata(target) {
                    Ok(meta) => meta,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
                    }
                    Err(error) => {
                        return Err(ByteError::Failed(format!("cannot write {shown}: {error}")));
                    }
                };
                if !after.is_file() || FileFingerprint::from_metadata(&after) != expected {
                    return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
                }
                match std::fs::rename(&tmp_path, target) {
                    Ok(()) => {
                        guard.disarm();
                        return Ok(());
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::PermissionDenied
                                | std::io::ErrorKind::CrossesDevices
                        ) =>
                    {
                        // Drop `guard` to remove `tmp_path`, then fall back to
                        // in-place overwrite below (e.g. writable bind-mounted
                        // file inside a container directory).
                    }
                    Err(error) => {
                        return Err(ByteError::Failed(format!("cannot write {shown}: {error}")));
                    }
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
                ) =>
            {
                // Cannot create sibling temp in parent directory; fall back to
                // in-place overwrite below.
            }
            Err(error) => {
                return Err(ByteError::Failed(format!("cannot write {shown}: {error}")));
            }
        }
    }

    overwrite_existing_in_place(target, shown, bytes, expected)
}

/// Replaces a file on non-Unix platforms (Windows) via sibling temp + `rename`,
/// falling back to in-place overwrite on `PermissionDenied` or sharing
/// violations without recreating deleted files.
#[cfg(not(unix))]
fn replace_path_with_fallback(
    target: &Path,
    shown: &str,
    bytes: &[u8],
    expected: FileFingerprint,
) -> Result<(), ByteError> {
    use std::io::Write as _;

    let current = match std::fs::metadata(target) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
        }
        Err(error) => return Err(ByteError::Failed(format!("cannot write {shown}: {error}"))),
    };
    if !current.is_file() {
        return Err(ByteError::Failed(format!("{shown} is not a regular file")));
    }
    if FileFingerprint::from_metadata(&current) != expected {
        return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
    }

    if let Some(parent) = target.parent() {
        let tmp_path = parent.join(edit_temp_name());
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        {
            Ok(mut tmp_file) => {
                let mut guard = TempPathGuard::new(tmp_path.clone());
                tmp_file
                    .write_all(bytes)
                    .map_err(|error| ByteError::Failed(format!("cannot write {shown}: {error}")))?;
                drop(tmp_file);

                let after = match std::fs::metadata(target) {
                    Ok(meta) => meta,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
                    }
                    Err(error) => {
                        return Err(ByteError::Failed(format!("cannot write {shown}: {error}")));
                    }
                };
                if !after.is_file() || FileFingerprint::from_metadata(&after) != expected {
                    return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
                }
                match std::fs::rename(&tmp_path, target) {
                    Ok(()) => {
                        guard.disarm();
                        return Ok(());
                    }
                    Err(error)
                        if error.kind() == std::io::ErrorKind::PermissionDenied
                            || matches!(error.raw_os_error(), Some(5 | 32 | 33)) =>
                    {
                        // Guard removes `tmp_path` on drop; fall back to
                        // in-place overwrite below.
                    }
                    Err(error) => {
                        return Err(ByteError::Failed(format!("cannot write {shown}: {error}")));
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {}
            Err(error) => {
                return Err(ByteError::Failed(format!("cannot write {shown}: {error}")));
            }
        }
    }

    overwrite_existing_in_place(target, shown, bytes, expected)
}

/// Overwrites an existing file in place without `O_CREAT`, verifying the
/// opened handle's fingerprint before truncating.
fn overwrite_existing_in_place(
    target: &Path,
    shown: &str,
    bytes: &[u8],
    expected: FileFingerprint,
) -> Result<(), ByteError> {
    use std::io::Write as _;

    let mut file = match std::fs::OpenOptions::new().write(true).open(target) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
        }
        Err(error) => return Err(ByteError::Failed(format!("cannot write {shown}: {error}"))),
    };
    let current = file
        .metadata()
        .map_err(|error| ByteError::Failed(format!("cannot write {shown}: {error}")))?;
    if !current.is_file() {
        return Err(ByteError::Failed(format!("{shown} is not a regular file")));
    }
    if FileFingerprint::from_metadata(&current) != expected {
        return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
    }
    file.set_len(0)
        .and_then(|()| file.write_all(bytes))
        .map_err(|error| ByteError::Failed(format!("cannot write {shown}: {error}")))
}

/// Splits a managed write path into safe components.
///
/// A managed Computer writes only through its folder, so an absolute path or a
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
            "the path is absolute; a managed Computer writes only inside the Bot's folder: {shown}"
        ));
    }
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => components.push(part.to_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "the path uses `..`, which a managed Computer does not write through: {shown}"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "the path is absolute; a managed Computer writes only inside the Bot's folder: {shown}"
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
    append: bool,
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
    let mut flags =
        libc::O_WRONLY | libc::O_CREAT | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    if append {
        flags |= libc::O_APPEND;
    }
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

/// Error returned by [`open_file_below_root`] when opening a regular file
/// strictly below a trusted root without following symlinks.
#[derive(Debug)]
pub(super) enum OpenBelowError {
    NotFound,
    Unsafe(&'static str),
    Io,
}

/// Opens a regular file strictly below `root` without following any symlink at
/// `root`, any intermediate directory, or the final file component.
///
/// On Unix, every component is walked with `openat` + `O_NOFOLLOW` +
/// `O_CLOEXEC` (and `O_DIRECTORY` for directories, `O_NONBLOCK` for the final
/// file), eliminating check-then-open TOCTOU races. When `reject_hard_links` is
/// true, files with `nlink() > 1` are also refused via `fstat` on the opened
/// descriptor.
#[cfg(unix)]
pub(super) fn open_file_below_root(
    root: &Path,
    path: &Path,
    reject_hard_links: bool,
) -> Result<(std::fs::File, std::fs::Metadata), OpenBelowError> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    use std::os::unix::fs::MetadataExt as _;

    let relative = path
        .strip_prefix(root)
        .map_err(|_| OpenBelowError::Unsafe("transcript path escapes its allowed root"))?;
    let mut parts: Vec<OsString> = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_os_string()),
            _ => {
                return Err(OpenBelowError::Unsafe(
                    "transcript path contains an invalid component",
                ));
            }
        }
    }
    let Some(name) = parts.pop() else {
        return Err(OpenBelowError::Unsafe(
            "transcript path is not a regular file",
        ));
    };

    let mut dir = open_directory_path(root).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            return OpenBelowError::NotFound;
        }
        match error.raw_os_error() {
            Some(libc::ELOOP) => OpenBelowError::Unsafe("transcript path uses a symlink"),
            Some(libc::ENOTDIR)
                if std::fs::symlink_metadata(root)
                    .is_ok_and(|meta| meta.file_type().is_symlink()) =>
            {
                OpenBelowError::Unsafe("transcript path uses a symlink")
            }
            Some(libc::ENOTDIR) => OpenBelowError::Unsafe("transcript path is not a directory"),
            _ => OpenBelowError::Io,
        }
    })?;

    for part in &parts {
        dir = open_directory_at(&dir, part).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                return OpenBelowError::NotFound;
            }
            match error.raw_os_error() {
                Some(libc::ELOOP) => OpenBelowError::Unsafe("transcript path uses a symlink"),
                Some(libc::ENOTDIR) if is_symlink_at(&dir, part) => {
                    OpenBelowError::Unsafe("transcript path uses a symlink")
                }
                Some(libc::ENOTDIR) => OpenBelowError::Unsafe("transcript path is not a directory"),
                _ => OpenBelowError::Io,
            }
        })?;
    }

    let c_leaf = c_name(&name)
        .map_err(|_| OpenBelowError::Unsafe("transcript path contains an invalid component"))?;
    let flags = libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `dir` is a live directory descriptor and `c_leaf` is
    // NUL-terminated; a non-negative return is a fresh owned descriptor.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), c_leaf.as_ptr(), flags) };
    if fd < 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::NotFound {
            return Err(OpenBelowError::NotFound);
        }
        return Err(match error.raw_os_error() {
            Some(libc::ELOOP) => OpenBelowError::Unsafe("transcript path uses a symlink"),
            Some(libc::ENXIO | libc::EISDIR) => {
                OpenBelowError::Unsafe("transcript path is not a regular file")
            }
            _ => OpenBelowError::Io,
        });
    }
    // SAFETY: `fd` is a fresh descriptor returned by `openat`.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let metadata = file.metadata().map_err(|_| OpenBelowError::Io)?;
    if !metadata.is_file() {
        return Err(OpenBelowError::Unsafe(
            "transcript path is not a regular file",
        ));
    }
    if reject_hard_links && metadata.nlink() > 1 {
        return Err(OpenBelowError::Unsafe("transcript path uses a hard link"));
    }
    Ok((file, metadata))
}

/// Non-Unix fallback for [`open_file_below_root`], verifying `root` and every
/// normal component against symlinks and Windows reparse points before opening.
#[cfg(not(unix))]
pub(super) fn open_file_below_root(
    root: &Path,
    path: &Path,
    reject_hard_links: bool,
) -> Result<(std::fs::File, std::fs::Metadata), OpenBelowError> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| OpenBelowError::Unsafe("transcript path escapes its allowed root"))?;
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_os_string()),
            _ => {
                return Err(OpenBelowError::Unsafe(
                    "transcript path contains an invalid component",
                ));
            }
        }
    }
    let Some(name) = parts.pop() else {
        return Err(OpenBelowError::Unsafe(
            "transcript path is not a regular file",
        ));
    };

    let root_meta = std::fs::symlink_metadata(root).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            OpenBelowError::NotFound
        } else {
            OpenBelowError::Io
        }
    })?;
    if root_meta.file_type().is_symlink() || is_reparse_point(&root_meta) {
        return Err(OpenBelowError::Unsafe("transcript path uses a symlink"));
    }
    if !root_meta.is_dir() {
        return Err(OpenBelowError::Unsafe("transcript path is not a directory"));
    }

    let mut current = root.to_path_buf();
    for part in &parts {
        current.push(part);
        let meta = std::fs::symlink_metadata(&current).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                OpenBelowError::NotFound
            } else {
                OpenBelowError::Io
            }
        })?;
        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            return Err(OpenBelowError::Unsafe("transcript path uses a symlink"));
        }
        if !meta.is_dir() {
            return Err(OpenBelowError::Unsafe("transcript path is not a directory"));
        }
    }

    current.push(&name);
    let leaf_meta = std::fs::symlink_metadata(&current).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            OpenBelowError::NotFound
        } else {
            OpenBelowError::Io
        }
    })?;
    if leaf_meta.file_type().is_symlink() || is_reparse_point(&leaf_meta) {
        return Err(OpenBelowError::Unsafe("transcript path uses a symlink"));
    }
    if !leaf_meta.is_file() {
        return Err(OpenBelowError::Unsafe(
            "transcript path is not a regular file",
        ));
    }
    if reject_hard_links && is_hard_link(&current, &leaf_meta) {
        return Err(OpenBelowError::Unsafe("transcript path uses a hard link"));
    }

    let file = std::fs::OpenOptions::new()
        .read(true)
        .open(&current)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                OpenBelowError::NotFound
            } else {
                OpenBelowError::Io
            }
        })?;
    let metadata = file.metadata().map_err(|_| OpenBelowError::Io)?;
    if !metadata.is_file() {
        return Err(OpenBelowError::Unsafe(
            "transcript path is not a regular file",
        ));
    }
    Ok((file, metadata))
}

/// An opened `.neha-outputs` spill directory pinned against symlink swaps.
///
/// On Unix, every open, create, stat, and unlink runs relative to the opened
/// directory descriptor with `O_NOFOLLOW` so a Hosted sandbox shell cannot
/// redirect host spill writes or pruning outside the workspace via symlinks.
#[cfg(unix)]
pub(super) struct SpillDir {
    dir: std::fs::File,
}

#[cfg(unix)]
impl SpillDir {
    /// Opens or creates `anchor / relative_parent / dir_name` without following
    /// symlinks along `relative_parent` or `dir_name`.
    pub(super) fn open_or_create(
        anchor: &Path,
        relative_parent: &Path,
        dir_name: &str,
        _strict_ancestors: bool,
    ) -> std::io::Result<Self> {
        let mut current = open_directory_path(anchor)?;
        for component in relative_parent.components() {
            match component {
                Component::Normal(part) => {
                    current = open_directory_at(&current, part)?;
                }
                Component::CurDir => {}
                _ => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "spill parent path must be relative without parent traversal",
                    ));
                }
            }
        }
        let dir = open_or_create_directory(&current, OsStr::new(dir_name), dir_name)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        Ok(Self { dir })
    }

    /// Atomically creates a new private (`0600`) spill file inside this folder
    /// without following symlinks.
    pub(super) fn create_new_file(&self, file_name: &str) -> std::io::Result<std::fs::File> {
        use std::os::fd::{AsRawFd as _, FromRawFd as _};

        let name = c_name(OsStr::new(file_name))
            .map_err(|message| std::io::Error::new(std::io::ErrorKind::InvalidInput, message))?;
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: `self.dir` is a live directory descriptor and `name` is
        // NUL-terminated; a non-negative return is a fresh owned descriptor.
        let fd =
            unsafe { libc::openat(self.dir.as_raw_fd(), name.as_ptr(), flags, super::FILE_MODE) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `fd` is a fresh descriptor returned by `openat`.
        Ok(unsafe { std::fs::File::from_raw_fd(fd) })
    }

    /// Unlinks one file directly inside this pinned directory.
    pub(super) fn unlink(&self, file_name: &str) {
        use std::os::fd::AsRawFd as _;

        let Ok(name) = c_name(OsStr::new(file_name)) else {
            return;
        };
        // SAFETY: `self.dir` is a live directory descriptor and `name` is
        // NUL-terminated.
        unsafe {
            libc::unlinkat(self.dir.as_raw_fd(), name.as_ptr(), 0);
        }
    }

    /// Best-effort cleanup of stale or excess regular `.log` files directly
    /// inside this pinned directory.
    pub(super) fn prune_logs(
        &self,
        now: std::time::SystemTime,
        max_files: usize,
        max_age: std::time::Duration,
    ) {
        use std::os::fd::{AsRawFd as _, IntoRawFd as _};

        let Ok(opened) = open_directory_at(&self.dir, OsStr::new(".")) else {
            return;
        };
        // SAFETY: `opened` transfers ownership of a valid directory descriptor
        // to `fdopendir`, which `closedir` releases below.
        let stream = unsafe { libc::fdopendir(opened.into_raw_fd()) };
        if stream.is_null() {
            return;
        }
        let mut kept: Vec<(std::time::SystemTime, OsString)> = Vec::new();
        while let Ok(Some(name)) = next_directory_entry(stream) {
            if Path::new(&name).extension().and_then(OsStr::to_str) != Some("log") {
                continue;
            }
            let Ok(stat) = fstatat(&self.dir, &name) else {
                continue;
            };
            if (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
                continue;
            }
            let modified = spill_stat_modified(&stat);
            if now.duration_since(modified).is_ok_and(|age| age > max_age) {
                if let Ok(c) = c_name(&name) {
                    // SAFETY: `self.dir` is a live directory descriptor and `c`
                    // is NUL-terminated.
                    unsafe {
                        libc::unlinkat(self.dir.as_raw_fd(), c.as_ptr(), 0);
                    }
                }
            } else {
                kept.push((modified, name));
            }
        }
        // SAFETY: `stream` is the open directory stream created above.
        unsafe {
            libc::closedir(stream);
        }
        let retain = max_files.saturating_sub(1);
        if kept.len() > retain {
            kept.sort_by_key(|entry| std::cmp::Reverse(entry.0));
            for (_, stale) in kept.into_iter().skip(retain) {
                if let Ok(c) = c_name(&stale) {
                    // SAFETY: `self.dir` is a live directory descriptor and `c`
                    // is NUL-terminated.
                    unsafe {
                        libc::unlinkat(self.dir.as_raw_fd(), c.as_ptr(), 0);
                    }
                }
            }
        }
    }
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
fn spill_stat_modified(stat: &libc::stat) -> std::time::SystemTime {
    let secs = stat.st_mtime as i64;
    let nanos = (stat.st_mtime_nsec as i64).clamp(0, 999_999_999) as u32;
    if secs >= 0 {
        std::time::UNIX_EPOCH + std::time::Duration::new(secs as u64, nanos)
    } else {
        std::time::UNIX_EPOCH
    }
}

/// An opened `.neha-outputs` spill directory verified against reparse points.
#[cfg(windows)]
pub(super) struct SpillDir {
    path: PathBuf,
}

#[cfg(windows)]
impl SpillDir {
    pub(super) fn open_or_create(
        anchor: &Path,
        relative_parent: &Path,
        dir_name: &str,
        strict_ancestors: bool,
    ) -> std::io::Result<Self> {
        let target = if relative_parent.as_os_str().is_empty() {
            anchor.join(dir_name)
        } else {
            anchor.join(relative_parent).join(dir_name)
        };
        let path = if strict_ancestors {
            win::create_verified_directory(&target)?
        } else {
            win::create_workspace_directory(&target)?
        };
        Ok(Self { path })
    }

    pub(super) fn create_new_file(&self, file_name: &str) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.path.join(file_name))
    }

    pub(super) fn unlink(&self, file_name: &str) {
        let _ = std::fs::remove_file(self.path.join(file_name));
    }

    pub(super) fn prune_logs(
        &self,
        now: std::time::SystemTime,
        max_files: usize,
        max_age: std::time::Duration,
    ) {
        let Ok(entries) = std::fs::read_dir(&self.path) else {
            return;
        };
        let mut kept: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(OsStr::to_str) != Some("log") {
                continue;
            }
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.is_file() || is_reparse_point(&metadata) {
                continue;
            }
            let modified = metadata
                .modified()
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            if now.duration_since(modified).is_ok_and(|age| age > max_age) {
                let _ = std::fs::remove_file(&path);
            } else {
                kept.push((modified, path));
            }
        }
        let retain = max_files.saturating_sub(1);
        if kept.len() > retain {
            kept.sort_by_key(|entry| std::cmp::Reverse(entry.0));
            for (_, stale) in kept.into_iter().skip(retain) {
                let _ = std::fs::remove_file(stale);
            }
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub(super) struct SpillDir;

#[cfg(not(any(unix, windows)))]
impl SpillDir {
    pub(super) fn open_or_create(
        _anchor: &Path,
        _relative_parent: &Path,
        _dir_name: &str,
        _strict_ancestors: bool,
    ) -> std::io::Result<Self> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "spill files are unsupported on this platform",
        ))
    }

    pub(super) fn create_new_file(&self, _file_name: &str) -> std::io::Result<std::fs::File> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "spill files are unsupported on this platform",
        ))
    }

    pub(super) fn unlink(&self, _file_name: &str) {}

    pub(super) fn prune_logs(
        &self,
        _now: std::time::SystemTime,
        _max_files: usize,
        _max_age: std::time::Duration,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PathStyle, directory_component_allowed, normalize_dos_path, relative_components,
        requested_input, same_path,
    };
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

    #[test]
    fn a_windows_workspace_walk_allows_reparse_ancestors_but_not_the_final_directory() {
        assert!(directory_component_allowed(false, true, false, false));
        assert!(directory_component_allowed(false, true, true, true));
        assert!(!directory_component_allowed(false, false, false, true));
        assert!(
            directory_component_allowed(true, true, false, true),
            "a OneDrive or Dev Drive ancestor junction may be followed"
        );
        assert!(!directory_component_allowed(true, true, false, false));
        assert!(
            !directory_component_allowed(true, true, true, true),
            "the Workspace root itself must stay an ordinary directory"
        );
    }

    #[test]
    fn verbatim_windows_paths_fold_before_comparison() {
        let verbatim = normalize_dos_path(Path::new(r"\\?\C:\Users\Ada\project"));
        assert_eq!(verbatim, PathBuf::from(r"C:\Users\Ada\project"));
        assert_eq!(
            normalize_dos_path(Path::new(r"\\?\UNC\server\share\project")),
            PathBuf::from(r"\\server\share\project")
        );
        assert!(same_path(Path::new("/a"), Path::new("/a")));
        assert!(!same_path(Path::new("/a"), Path::new("/a/project")));
    }

    #[cfg(unix)]
    #[test]
    fn edit_replace_detects_toctou_preserves_hardlinks_and_falls_back_on_readonly_parent() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();

        // 1. Mode::Managed TOCTOU modification & deletion rejection, with zero
        //    leftover temp files and no deleted-file recreation.
        let managed_root = dir.path().join("managed");
        std::fs::create_dir(&managed_root).unwrap();
        let target = managed_root.join("note.txt");
        std::fs::write(&target, "v1").unwrap();
        let root_fd = std::fs::File::open(&managed_root).unwrap();
        let meta_v1 = std::fs::metadata(&target).unwrap();
        let fp_v1 = super::FileFingerprint::from_metadata(&meta_v1);

        // Concurrent modification changes len -> rejected.
        std::fs::write(&target, "v1-concurrent").unwrap();
        let err =
            super::replace_managed_file(&root_fd, "note.txt", b"v2", fp_v1, 0o644, &|_| Ok(()))
                .unwrap_err();
        assert!(
            err.to_string().contains(super::EDIT_CONFLICT_ERROR),
            "{err}"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "v1-concurrent");

        // Concurrent deletion -> rejected without recreating the file.
        std::fs::remove_file(&target).unwrap();
        let err =
            super::replace_managed_file(&root_fd, "note.txt", b"v2", fp_v1, 0o644, &|_| Ok(()))
                .unwrap_err();
        assert!(
            err.to_string().contains(super::EDIT_CONFLICT_ERROR),
            "{err}"
        );
        assert!(!target.exists(), "deleted file must not be recreated");
        assert!(
            std::fs::read_dir(&managed_root).unwrap().next().is_none(),
            "no leftover .neha-edit temp files"
        );

        // 2. Mode::Machine hardlink preservation (falls back to in-place).
        let machine_dir = dir.path().join("machine");
        std::fs::create_dir(&machine_dir).unwrap();
        let link_a = machine_dir.join("a.txt");
        let link_b = machine_dir.join("b.txt");
        std::fs::write(&link_a, "shared-v1").unwrap();
        std::fs::hard_link(&link_a, &link_b).unwrap();
        let meta_a = std::fs::metadata(&link_a).unwrap();
        let fp_a = super::FileFingerprint::from_metadata(&meta_a);
        super::replace_machine_unix(&link_a, "a.txt", b"shared-v2", fp_a, &meta_a).unwrap();
        assert_eq!(std::fs::read_to_string(&link_a).unwrap(), "shared-v2");
        assert_eq!(
            std::fs::read_to_string(&link_b).unwrap(),
            "shared-v2",
            "hardlink must remain intact after edit"
        );

        // 3. Mode::Machine read-only parent directory falls back to in-place.
        let ro_dir = dir.path().join("readonly_parent");
        std::fs::create_dir(&ro_dir).unwrap();
        let ro_file = ro_dir.join("editable.txt");
        std::fs::write(&ro_file, "before").unwrap();
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let meta_ro = std::fs::metadata(&ro_file).unwrap();
        let fp_ro = super::FileFingerprint::from_metadata(&meta_ro);
        let result =
            super::replace_machine_unix(&ro_file, "editable.txt", b"after", fp_ro, &meta_ro);
        // Restore write permission before asserting so TempDir cleans up cleanly.
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        result.expect("in-place fallback succeeds in read-only parent dir");
        assert_eq!(std::fs::read_to_string(&ro_file).unwrap(), "after");
    }
}
