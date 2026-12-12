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
use neha_computer::{Action, ActionResult, ByteError, ComputerRuntime, Picture, ToolOutput};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::FileType;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};

use super::pool::{SshLease, SshPool};
use super::{SshTarget, read_only_refusal};

/// How many directory entries one listing returns.
const MAX_LIST_ENTRIES: usize = 1000;

/// A runtime whose work runs on an SSH Computer.
pub(crate) struct SshRuntime {
    pool: Arc<SshPool>,
    target: SshTarget,
    timeout: Duration,
    /// The directory the run works in; the workspace is the default.
    working_dir: Option<String>,
    /// The picture the last action returned, until the loop takes it.
    picture: Mutex<Option<Picture>>,
}

impl SshRuntime {
    /// Builds a runtime over one Computer's connection pool.
    pub(crate) fn new(pool: Arc<SshPool>, target: SshTarget, timeout: Duration) -> Self {
        Self {
            pool,
            target,
            timeout,
            working_dir: None,
            picture: Mutex::new(None),
        }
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

    /// Opens one SFTP session, keeping its connection lease for the action.
    async fn sftp(&self) -> Result<(SshLease, SftpSession), String> {
        let lease = self
            .pool
            .acquire(&self.target)
            .await
            .map_err(|error| error.message().to_owned())?;
        let channel = lease
            .connection()
            .open_session()
            .await
            .map_err(|error| error.message().to_owned())?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|error| format!("cannot request the SFTP subsystem: {error}"))?;
        let session = SftpSession::new(channel.into_stream())
            .await
            .map_err(|error| format!("the SFTP subsystem is not available: {error}"))?;

        Ok((lease, session))
    }

    async fn shell(&self, command: &str) -> ActionResult {
        if self.target.config.read_only {
            return ActionResult::failed(
                read_only_refusal("shell").unwrap_or("this SSH Computer is read-only"),
            );
        }
        let command = self.in_base(command);
        self.run_command(command, Vec::new()).await
    }

    async fn run_script(&self, content: &str, arguments: &[String]) -> ActionResult {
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
        match self.pool.acquire(&self.target).await {
            Ok(lease) => super::exec::run(lease.connection(), command, stdin, self.timeout).await,
            Err(error) => ActionResult::failed(error.message().to_owned()),
        }
    }

    async fn read_file(&self, path: &str) -> ActionResult {
        let path = self.path(path);
        let (_lease, session) = match self.sftp().await {
            Ok(session) => session,
            Err(error) => return ActionResult::failed(error),
        };
        let metadata = match session.metadata(&path).await {
            Ok(metadata) => metadata,
            Err(error) => {
                return ActionResult::failed(format!("cannot read {path}: {error}"));
            }
        };
        if !metadata.is_regular() {
            return ActionResult::failed(format!("{path} is not a file"));
        }
        let length = metadata.len();
        let (bytes, tail) = if length <= MAX_READ_BYTES as u64 {
            let mut file = match session.open(&path).await {
                Ok(file) => file,
                Err(error) => {
                    return ActionResult::failed(format!("cannot read {path}: {error}"));
                }
            };
            let mut bytes = Vec::new();
            // A file that grows after its metadata was read must not be read
            // without a bound.
            let read = (&mut file)
                .take(MAX_READ_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .await;
            let _ = file.close().await;
            if let Err(error) = read {
                return ActionResult::failed(format!("cannot read {path}: {error}"));
            }
            if bytes.len() > MAX_READ_BYTES {
                return ActionResult::failed(format!(
                    "the file is larger than the {MAX_READ_BYTES}-byte read limit: {path}"
                ));
            }
            (bytes, None)
        } else {
            let mut file = match session.open(&path).await {
                Ok(file) => file,
                Err(error) => {
                    return ActionResult::failed(format!("cannot read {path}: {error}"));
                }
            };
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
                let _ = file.close().await;
                return ActionResult::failed(format!("cannot read {path}: {error}"));
            }
            let _ = file.close().await;
            (head, Some(tail))
        };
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
        let (_lease, session) = match self.sftp().await {
            Ok(session) => session,
            Err(error) => return ActionResult::failed(error),
        };
        create_parents(&session, &path).await;
        match session.write(&path, content.as_bytes()).await {
            Ok(()) => ActionResult::succeeded(ToolOutput::full(format!(
                "wrote {} bytes to {path}",
                content.len()
            ))),
            Err(error) => ActionResult::failed(format!("cannot write {path}: {error}")),
        }
    }

    async fn list_files(&self, path: &str) -> ActionResult {
        let path = self.path(path);
        let (_lease, session) = match self.sftp().await {
            Ok(session) => session,
            Err(error) => return ActionResult::failed(error),
        };
        let entries = match session.read_dir(&path).await {
            Ok(entries) => entries,
            Err(error) => return ActionResult::failed(format!("cannot list {path}: {error}")),
        };
        let mut lines = Vec::new();
        for entry in entries {
            if lines.len() == MAX_LIST_ENTRIES {
                break;
            }
            let kind = match entry.file_type() {
                FileType::Dir => "dir ",
                FileType::File => "file",
                FileType::Symlink => "link",
                FileType::Other => "?   ",
            };
            lines.push(format!("{kind} {}", entry.file_name()));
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
            let (_lease, session) = self.sftp().await.map_err(ByteError::Failed)?;
            let metadata = session
                .metadata(&path)
                .await
                .map_err(|error| byte_error("read", &path, error))?;
            if metadata.len() > neha::file::MAX_FILE_BYTES {
                return Err(too_large());
            }
            let bytes = session
                .read(&path)
                .await
                .map_err(|error| byte_error("read", &path, error))?;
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
            let (_lease, session) = self.sftp().await.map_err(ByteError::Failed)?;
            create_parents(&session, &path).await;
            session
                .write(&path, &bytes)
                .await
                .map_err(|error| byte_error("write", &path, error))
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
async fn create_parents(session: &SftpSession, path: &str) {
    for directory in parent_directories(path) {
        if session.metadata(&directory).await.is_err() {
            let _ = session.create_dir(&directory).await;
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

/// Maps one SFTP error to the byte transfer outcome the run reads.
fn byte_error(action: &str, path: &str, error: russh_sftp::client::error::Error) -> ByteError {
    use russh_sftp::client::error::Error as SftpError;

    match &error {
        SftpError::Status(_) | SftpError::Limited(_) => {
            ByteError::Failed(format!("cannot {action} {path}: {error}"))
        }
        SftpError::Timeout => ByteError::TimedOut(format!("{path} did not answer in time")),
        _ => ByteError::Lost(format!(
            "the SSH connection was lost while trying to {action} {path}: {error}"
        )),
    }
}
