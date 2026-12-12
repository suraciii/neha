//! The runtime that acts on one SSH Computer.
//!
//! Every action opens one channel on the pooled connection: a shell or script
//! runs through `exec`, and the file actions use the SFTP subsystem. Nothing
//! is installed on the host, no directory is created except a written file's
//! parents, and the run's environment and secret files never cross the
//! connection.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use neha::folder::{PathStyle, action_path_for};
use neha_computer::local::MAX_WRITE_BYTES;
use neha_computer::output::{
    FileContent, HEAD_BYTES, MAX_READ_BYTES, TAIL_BYTES, render_file, truncate,
};
use neha_computer::{
    Action, ActionResult, ActionStatus, ByteError, ComputerRuntime, Picture, ToolOutput,
};
use russh::client::Msg;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::{Config as SftpConfig, RawSftpSession, SftpSession};
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags, StatusCode};
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};

use super::pool::{
    CHANGED_AFTER_START, SshLease, SshPool, connection_failure_text, sftp_error_text,
};
use super::{SshError, SshTarget, read_only_refusal};

/// How many directory entries one listing returns.
pub(super) const MAX_LIST_ENTRIES: usize = 1000;
/// How many bytes one SFTP write request carries.
///
/// This is the library's own preferred write packet, well under the SFTP
/// protocol's usual maximum packet, so every host accepts a request.
pub(super) const MAX_SFTP_WRITE: usize = 32 * 1024;

/// A runtime whose work runs on an SSH Computer.
pub(crate) struct SshRuntime {
    pool: Arc<SshPool>,
    target: SshTarget,
    /// The Computer generation this runtime's settings snapshot belongs to.
    generation: u64,
    timeout: Duration,
    /// The directory the run works in; the workspace is the default.
    working_dir: Option<String>,
    /// The picture the last action returned, until the loop takes it.
    picture: Mutex<Option<Picture>>,
}

impl SshRuntime {
    /// Builds a runtime over one Computer's connection pool.
    pub(crate) fn new(pool: Arc<SshPool>, target: SshTarget, timeout: Duration) -> Self {
        let generation = pool.generation(target.computer);
        Self {
            pool,
            target,
            generation,
            timeout,
            working_dir: None,
            picture: Mutex::new(None),
        }
    }

    /// Whether the Computer's settings or credential changed after this
    /// runtime took its snapshot.
    ///
    /// Every action asks this before it reaches for a connection. Once the
    /// owner edits the Computer or replaces its credential, the settings this
    /// Run started with describe a host the owner has left, so nothing more
    /// runs there under them.
    pub(crate) fn is_stale(&self) -> bool {
        self.pool.generation(self.target.computer) != self.generation
    }

    /// Sets the directory this run's actions work in.
    #[must_use]
    pub(crate) fn with_working_dir(mut self, directory: impl Into<String>) -> Self {
        self.working_dir = Some(directory.into());
        self
    }

    /// The remote base directory: the run's directory, then the configured
    /// workspace, then none.
    fn base(&self) -> &str {
        self.working_dir
            .as_deref()
            .unwrap_or(self.target.workspace.as_str())
    }

    /// Resolves one action path the way this Computer reads it.
    fn path(&self, input: &str) -> String {
        let path = action_path_for(input, PathStyle::Posix).unwrap_or_else(|| input.to_owned());
        if PathStyle::Posix.is_absolute(&path) {
            return path;
        }
        let base = self.base();
        if base.is_empty() {
            return path;
        }
        let base = base.trim_end_matches('/');
        if base.is_empty() {
            return format!("/{path}");
        }
        if path == "." {
            return base.to_owned();
        }

        format!("{base}/{path}")
    }

    /// Runs one shell command in the base directory when there is one.
    fn in_base(&self, command: &str) -> String {
        let base = self.base();
        if base.is_empty() {
            return command.to_owned();
        }

        format!("cd -- {} && {command}", quote(base))
    }

    fn keep_picture(&self, picture: Picture) {
        if let Ok(mut slot) = self.picture.lock() {
            *slot = Some(picture);
        }
    }

    /// Opens one SFTP channel, keeping its connection lease for the action.
    ///
    /// The generation is checked before the connection is taken, and the pool
    /// checks it again, so a stale snapshot neither dials nor reads a
    /// credential.
    async fn sftp_channel(&self) -> Result<(SshLease, russh::ChannelStream<Msg>), SshError> {
        if self.is_stale() {
            return Err(SshError::Refused(CHANGED_AFTER_START.to_owned()));
        }
        let lease = self.pool.acquire(&self.target, self.generation).await?;
        let channel = lease.connection().open_session().await?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|error| {
                SshError::Refused(format!(
                    "cannot request the SFTP subsystem: {}",
                    connection_failure_text(&error)
                ))
            })?;

        Ok((lease, channel.into_stream()))
    }

    /// Opens one high-level SFTP session, keeping its connection lease.
    async fn sftp(&self) -> Result<(SshLease, SftpSession), SshError> {
        let (lease, stream) = self.sftp_channel().await?;
        let session = SftpSession::new(stream).await.map_err(|error| {
            SshError::Refused(format!(
                "the SFTP subsystem is not available: {}",
                sftp_error_text(&error)
            ))
        })?;

        Ok((lease, session))
    }

    /// Opens one raw SFTP session, keeping its connection lease.
    ///
    /// The raw session serves the bounded operations: a directory listing
    /// reads one reply at a time so it can stop at the limit, and a write
    /// knows which failures happened before any byte left this process.
    /// Its default configuration bounds every reply packet.
    async fn raw_sftp(&self) -> Result<(SshLease, RawSftpSession), SshError> {
        let (lease, stream) = self.sftp_channel().await?;
        let session = RawSftpSession::new_with_config(stream, SftpConfig::default());
        session.init().await.map_err(|error| {
            SshError::Refused(format!(
                "the SFTP subsystem is not available: {}",
                sftp_error_text(&error)
            ))
        })?;

        Ok((lease, session))
    }

    async fn shell(&self, command: &str) -> ActionResult {
        if self.is_stale() {
            return ActionResult::failed(CHANGED_AFTER_START);
        }
        if self.target.config.read_only {
            return ActionResult::failed(
                read_only_refusal("shell").unwrap_or("this SSH Computer is read-only"),
            );
        }
        let command = self.in_base(command);
        self.run_command(command, Vec::new()).await
    }

    async fn run_script(&self, content: &str, arguments: &[String]) -> ActionResult {
        if self.is_stale() {
            return ActionResult::failed(CHANGED_AFTER_START);
        }
        if self.target.config.read_only {
            return ActionResult::failed(
                read_only_refusal("run_skill_script").unwrap_or("this SSH Computer is read-only"),
            );
        }
        let mut command = String::from("sh -s --");
        for argument in arguments {
            command.push(' ');
            command.push_str(&quote(argument));
        }
        self.run_command(self.in_base(&command), content.as_bytes().to_vec())
            .await
    }

    async fn run_command(&self, command: String, stdin: Vec<u8>) -> ActionResult {
        match self.pool.acquire(&self.target, self.generation).await {
            Ok(lease) => super::exec::run(lease.connection(), command, stdin, self.timeout).await,
            Err(error) => ActionResult::failed(error.message().to_owned()),
        }
    }

    async fn read_file(&self, path: &str) -> ActionResult {
        if self.is_stale() {
            return ActionResult::failed(CHANGED_AFTER_START);
        }
        let path = self.path(path);
        let (_lease, session) = match self.sftp().await {
            Ok(session) => session,
            Err(error) => return ActionResult::failed(error.message().to_owned()),
        };
        let metadata = match session.metadata(&path).await {
            Ok(metadata) => metadata,
            Err(error) => {
                return ActionResult::failed(format!(
                    "cannot read {path}: {}",
                    sftp_error_text(&error)
                ));
            }
        };
        if !metadata.is_regular() {
            return ActionResult::failed(format!("{path} is not a file"));
        }
        let length = metadata.len();
        let mut file = match session.open(&path).await {
            Ok(file) => file,
            Err(error) => {
                return ActionResult::failed(format!(
                    "cannot read {path}: {}",
                    sftp_error_text(&error)
                ));
            }
        };
        let (bytes, tail) = if length <= MAX_READ_BYTES as u64 {
            let mut bytes = Vec::new();
            // A file that grows after its metadata was read must not be read
            // without a bound.
            let read = (&mut file)
                .take(MAX_READ_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .await;
            if let Err(error) = read {
                return ActionResult::failed(format!(
                    "cannot read {path}: {}",
                    sftp_io_error_text(&error)
                ));
            }
            if bytes.len() > MAX_READ_BYTES {
                return ActionResult::failed(format!(
                    "the file is larger than the {MAX_READ_BYTES}-byte read limit: {path}"
                ));
            }
            (bytes, None)
        } else {
            let head_len = HEAD_BYTES.min(length as usize);
            let mut head = vec![0_u8; head_len];
            let tail_len = TAIL_BYTES.min(length as usize - head_len);
            let mut tail = vec![0_u8; tail_len];
            let read = async {
                file.read_exact(&mut head).await?;
                file.seek(std::io::SeekFrom::Start(length - tail_len as u64))
                    .await?;
                file.read_exact(&mut tail).await?;
                Ok::<(), std::io::Error>(())
            }
            .await;
            if let Err(error) = read {
                return ActionResult::failed(format!(
                    "cannot read {path}: {}",
                    sftp_io_error_text(&error)
                ));
            }
            (head, Some(tail))
        };
        let _ = file.close().await;
        match render_file(&bytes, tail.as_deref(), length, &path) {
            Ok(FileContent::Picture { picture, text }) => {
                self.keep_picture(picture);
                ActionResult::succeeded(ToolOutput::full(text))
            }
            Ok(FileContent::Text(output)) => ActionResult::succeeded(output),
            Err(error) => ActionResult::failed(error),
        }
    }

    async fn write_file(&self, path: &str, content: &str) -> ActionResult {
        if self.is_stale() {
            return ActionResult::failed(CHANGED_AFTER_START);
        }
        if self.target.config.read_only {
            return ActionResult::failed(
                read_only_refusal("write_file").unwrap_or("this SSH Computer is read-only"),
            );
        }
        if content.len() > MAX_WRITE_BYTES {
            return ActionResult::failed(format!(
                "the content is larger than {MAX_WRITE_BYTES} bytes"
            ));
        }
        let path = self.path(path);
        match self.write_path(&path, content.as_bytes()).await {
            Ok(()) => ActionResult::succeeded(ToolOutput::full(format!(
                "wrote {} bytes to {path}",
                content.len()
            ))),
            Err(ByteError::Lost(message)) => unknown(message),
            Err(error) => ActionResult::failed(error.to_string()),
        }
    }

    /// Writes one file over a raw SFTP session.
    ///
    /// The error says what is known about the bytes: a failure before the
    /// file is even opened is definite, while a lost connection after the
    /// first write request leaves their fate unknown.
    async fn write_path(&self, path: &str, bytes: &[u8]) -> Result<(), ByteError> {
        let (_lease, session) = self
            .raw_sftp()
            .await
            .map_err(|error| ByteError::Failed(error.message().to_owned()))?;
        create_parents(&session, path).await;
        let handle = session
            .open(
                path,
                OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
                FileAttributes::empty(),
            )
            .await
            .map_err(|error| byte_refusal("write", path, &error))?
            .handle;
        let mut offset = 0;
        for chunk in bytes.chunks(MAX_SFTP_WRITE) {
            match session.write(handle.clone(), offset, chunk.to_vec()).await {
                Ok(_) => offset += chunk.len() as u64,
                Err(error) => {
                    let _ = session.close(handle).await;
                    return Err(byte_after_send("write", path, &error));
                }
            }
        }
        session
            .close(handle)
            .await
            .map_err(|error| byte_after_send("write", path, &error))?;

        Ok(())
    }

    async fn list_files(&self, path: &str) -> ActionResult {
        if self.is_stale() {
            return ActionResult::failed(CHANGED_AFTER_START);
        }
        let path = self.path(path);
        let (_lease, session) = match self.raw_sftp().await {
            Ok(session) => session,
            Err(error) => return ActionResult::failed(error.message().to_owned()),
        };
        let handle = match session.opendir(&path).await {
            Ok(handle) => handle.handle,
            Err(error) => {
                return ActionResult::failed(format!(
                    "cannot list {path}: {}",
                    sftp_error_text(&error)
                ));
            }
        };
        let mut lines = Vec::new();
        let mut failure = None;
        let mut replies = 0;
        loop {
            // Every reply carries at least one entry a well-formed host wants
            // listed, so this cap only stops a host that keeps answering
            // without ever reaching the end of the directory.
            replies += 1;
            if replies > MAX_LIST_ENTRIES {
                break;
            }
            match session.readdir(handle.clone()).await {
                Ok(name) => {
                    // One reply is bounded by the session's maximum packet
                    // length, and the listing stops at its own limit without
                    // asking the host for another reply.
                    if name.files.is_empty() {
                        break;
                    }
                    for entry in name.files {
                        if lines.len() == MAX_LIST_ENTRIES {
                            break;
                        }
                        // The high-level listing dropped these two, so the
                        // bounded one does too.
                        if entry.filename == "." || entry.filename == ".." {
                            continue;
                        }
                        let kind = match entry.attrs.file_type() {
                            FileType::Dir => "dir ",
                            FileType::File => "file",
                            FileType::Symlink => "link",
                            FileType::Other => "?   ",
                        };
                        lines.push(format!("{kind} {}", entry.filename));
                    }
                    if lines.len() == MAX_LIST_ENTRIES {
                        break;
                    }
                }
                Err(error) if is_sftp_eof(&error) => break,
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        // A listing already gathered stays readable even if the close fails.
        let _ = session.close(handle).await;
        if let Some(error) = failure {
            return ActionResult::failed(format!(
                "cannot list {path}: {}",
                sftp_error_text(&error)
            ));
        }
        lines.sort();
        if lines.is_empty() {
            lines.push("(empty)".to_owned());
        }

        ActionResult::succeeded(truncate(lines.join("\n")))
    }
}

impl ComputerRuntime for SshRuntime {
    // The trait promises a `Send` future; `async fn` would not state that.
    #[allow(clippy::manual_async_fn)]
    fn execute(&self, action: Action) -> impl std::future::Future<Output = ActionResult> + Send {
        async move {
            match action {
                Action::Shell { command } => self.shell(&command).await,
                Action::ReadFile { path } => self.read_file(&path).await,
                Action::WriteFile { path, content } => self.write_file(&path, &content).await,
                Action::ListFiles { path } => self.list_files(&path).await,
                Action::RunScript {
                    content, arguments, ..
                } => self.run_script(&content, &arguments).await,
                Action::Screen { .. } => {
                    ActionResult::failed("this Computer has no screen for a run to act on")
                }
            }
        }
    }

    fn take_picture(&self) -> Option<Picture> {
        self.picture
            .lock()
            .ok()
            .and_then(|mut picture| picture.take())
    }

    #[allow(clippy::manual_async_fn)]
    fn read_bytes(
        &self,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, ByteError>> + Send {
        let path = self.path(path);
        async move {
            if self.is_stale() {
                return Err(ByteError::Failed(CHANGED_AFTER_START.to_owned()));
            }
            let (_lease, session) = self
                .sftp()
                .await
                .map_err(|error| ByteError::Failed(error.message().to_owned()))?;
            let metadata = session
                .metadata(&path)
                .await
                .map_err(|error| byte_read_error("read", &path, &error))?;
            // The source of a transfer is a plain file: a directory or a
            // device could stream without end or block forever. The metadata
            // follows a symbolic link, so a link is judged by what it points
            // at.
            if metadata.is_dir() {
                return Err(ByteError::Failed(format!(
                    "{path} is a directory, so its bytes cannot be read"
                )));
            }
            if !metadata.is_regular() {
                return Err(ByteError::Failed(format!(
                    "{path} is not a regular file, so its bytes cannot be read"
                )));
            }
            if metadata.len() > neha::file::MAX_FILE_BYTES {
                return Err(too_large());
            }
            let mut file = session
                .open(&path)
                .await
                .map_err(|error| byte_read_error("read", &path, &error))?;
            let mut bytes = Vec::new();
            // One byte past the limit proves an oversized file even when the
            // host under-reported its size, without unbounded reading.
            let read = (&mut file)
                .take(neha::file::MAX_FILE_BYTES + 1)
                .read_to_end(&mut bytes)
                .await;
            let _ = file.close().await;
            if let Err(error) = read {
                return Err(byte_read_io_error("read", &path, &error));
            }
            if bytes.len() as u64 > neha::file::MAX_FILE_BYTES {
                return Err(too_large());
            }

            Ok(bytes)
        }
    }

    #[allow(clippy::manual_async_fn)]
    fn write_bytes(
        &self,
        path: &str,
        bytes: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<(), ByteError>> + Send {
        let path = self.path(path);
        async move {
            if self.is_stale() {
                return Err(ByteError::Failed(CHANGED_AFTER_START.to_owned()));
            }
            if self.target.config.read_only {
                return Err(ByteError::Failed(
                    read_only_refusal("write_file")
                        .unwrap_or("this SSH Computer is read-only")
                        .to_owned(),
                ));
            }
            if bytes.len() as u64 > neha::file::MAX_FILE_BYTES {
                return Err(too_large());
            }
            self.write_path(&path, &bytes).await
        }
    }
}

/// The refusal of a file that exceeds one transfer's limit.
fn too_large() -> ByteError {
    ByteError::Failed(format!(
        "the file is larger than {} bytes",
        neha::file::MAX_FILE_BYTES
    ))
}

/// Quotes one POSIX shell word.
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Creates each parent directory of a written file, ignoring those that exist.
async fn create_parents(session: &RawSftpSession, path: &str) {
    for directory in parent_directories(path) {
        if session.stat(&directory).await.is_err() {
            let _ = session.mkdir(&directory, FileAttributes::empty()).await;
        }
    }
}

/// Returns each parent directory of a POSIX path, outermost first.
fn parent_directories(path: &str) -> Vec<String> {
    let absolute = path.starts_with('/');
    let Some(index) = path.rfind('/') else {
        return Vec::new();
    };
    if index == 0 {
        return Vec::new();
    }
    let parent = &path[..index];
    let mut directories = Vec::new();
    let mut current = String::new();
    for component in parent.split('/').filter(|component| !component.is_empty()) {
        if absolute || !current.is_empty() {
            current.push('/');
        }
        current.push_str(component);
        directories.push(current.clone());
    }

    directories
}

/// Whether an SFTP error is the protocol's end of a directory listing.
fn is_sftp_eof(error: &SftpError) -> bool {
    matches!(error, SftpError::Status(status) if status.status_code == StatusCode::Eof)
}

/// Whether an SFTP status says the channel itself is gone rather than the
/// host answering the request.
fn status_lost_the_connection(error: &SftpError) -> bool {
    matches!(
        error,
        SftpError::Status(status)
            if matches!(
                status.status_code,
                StatusCode::NoConnection | StatusCode::ConnectionLost
            )
    )
}

/// Maps a failure before any byte of a write reached the host: it failed.
fn byte_refusal(action: &str, path: &str, error: &SftpError) -> ByteError {
    ByteError::Failed(format!(
        "cannot {action} {path}: {}",
        sftp_error_text(error)
    ))
}

/// Maps a write failure after its first request left this process.
///
/// The host has the bytes by now, so its own answers are still definite and
/// every other failure leaves the outcome unknown.
fn byte_after_send(action: &str, path: &str, error: &SftpError) -> ByteError {
    if !status_lost_the_connection(error)
        && let SftpError::Status(_) | SftpError::Limited(_) = error
    {
        return byte_refusal(action, path, error);
    }
    if matches!(error, SftpError::Timeout) {
        return ByteError::Lost(format!(
            "the host did not answer while trying to {action} {path}; whether the bytes arrived is unknown"
        ));
    }

    ByteError::Lost(format!(
        "the SSH connection was lost while trying to {action} {path}; whether the bytes arrived is unknown"
    ))
}

/// Maps a failure of a byte read: nothing was written, so only an answer from
/// the host is a definite failure.
fn byte_read_error(action: &str, path: &str, error: &SftpError) -> ByteError {
    match error {
        SftpError::Status(_) | SftpError::Limited(_) => byte_refusal(action, path, error),
        SftpError::Timeout => ByteError::TimedOut(format!("{path} did not answer in time")),
        SftpError::IO(_) | SftpError::UnexpectedPacket | SftpError::UnexpectedBehavior(_) => {
            ByteError::Lost(format!(
                "the SSH connection was lost while trying to {action} {path}"
            ))
        }
    }
}

/// Maps a byte-read failure the high-level file type reported as an
/// [`std::io::Error`].
fn byte_read_io_error(action: &str, path: &str, error: &std::io::Error) -> ByteError {
    if let Some(inner) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<SftpError>())
    {
        return byte_read_error(action, path, inner);
    }
    if error.kind() == std::io::ErrorKind::TimedOut {
        return ByteError::TimedOut(format!("{path} did not answer in time"));
    }

    ByteError::Lost(format!(
        "the SSH connection was lost while trying to {action} {path}"
    ))
}

/// Names a read failure that arrived as an [`std::io::Error`].
///
/// The high-level file type puts the host's own status message into that
/// error's text, so only an error that still carries its protocol status is
/// named by that status; everything else gets our fixed sentence.
fn sftp_io_error_text(error: &std::io::Error) -> String {
    if let Some(inner) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<SftpError>())
    {
        return sftp_error_text(inner);
    }
    if error.kind() == std::io::ErrorKind::TimedOut {
        return "the request timed out".to_owned();
    }

    "the SFTP connection was lost".to_owned()
}

/// Builds the result of an action whose outcome never came back.
fn unknown(message: impl Into<String>) -> ActionResult {
    let message = message.into();
    ActionResult {
        status: ActionStatus::Unknown,
        output: ToolOutput::full(message.clone()),
        error: Some(message),
    }
}
