//! The runtime that acts on one SSH Computer.
//!
//! Every action opens one channel on the pooled connection: a shell or script
//! runs through `exec`, and the file actions use the SFTP subsystem. Nothing
//! is installed on the host, no directory is created except a written file's
//! parents, and the run's environment and secret files never cross the
//! connection.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use neha::computer::{
    Action, ActionResult, ActionStatus, BINARY_SNIFF_BYTES, ByteError, ComputerRuntime,
    FileContent, MAX_READ_BYTES, MAX_WRITE_BYTES, Picture, PictureEncoder, TextReadWindow,
    ToolOutput, apply_text_edit, looks_binary, picture_format, render_file, truncate,
};
use neha::folder::{PathStyle, action_path_for};
use russh::client::Msg;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::{Config as SftpConfig, RawSftpSession, SftpSession};
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags, StatusCode};
use tokio::io::AsyncReadExt as _;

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
pub struct SshRuntime {
    pool: Arc<SshPool>,
    target: SshTarget,
    /// The Computer generation this runtime's settings snapshot belongs to.
    generation: u64,
    timeout: Duration,
    /// The SFTP session settings every file action opens with.
    ///
    /// Production keeps the library's defaults; tests shorten the per-request
    /// answer deadline to prove an inner SFTP timeout still evicts a dead
    /// connection when the action's own deadline is longer.
    sftp_config: SftpConfig,
    /// The encoder that turns a recognized image file into a picture.
    encoder: PictureEncoder,
    /// The directory the run works in; the workspace is the default.
    working_dir: Option<String>,
    /// The picture the last action returned, until the loop takes it.
    picture: Mutex<Option<Picture>>,
}

impl SshRuntime {
    /// Builds a runtime over one Computer's connection pool.
    ///
    /// `generation` must come from the same consistent snapshot as `target`
    /// (see [`SshPool::consistent`](SshPool::consistent)): taking it here on its
    /// own would let a change land between the settings and the generation and
    /// produce a snapshot of the old settings that claims to be current.
    /// `encoder` decodes an image file a read recognizes into the picture the
    /// loop receives; the adapter supplies it so this crate links no codec.
    pub fn new(
        pool: Arc<SshPool>,
        target: SshTarget,
        generation: u64,
        timeout: Duration,
        encoder: PictureEncoder,
    ) -> Self {
        Self {
            pool,
            target,
            generation,
            timeout,
            sftp_config: SftpConfig::default(),
            encoder,
            working_dir: None,
            picture: Mutex::new(None),
        }
    }

    /// Sets the per-request SFTP reply deadline (tests only).
    ///
    /// Production keeps the library's 10s default so an action answers within
    /// its own time limit; a test sets a shorter one to reach the inner timeout
    /// before the outer action deadline.
    #[cfg(test)]
    pub(crate) fn with_sftp_request_timeout(mut self, secs: u64) -> Self {
        self.sftp_config.request_timeout_secs = secs;
        self
    }

    /// Whether the Computer's settings or credential changed after this
    /// runtime took its snapshot.
    ///
    /// Every action asks this before it reaches for a connection. Once the
    /// owner edits the Computer or replaces its credential, the settings this
    /// Run started with describe a host the owner has left, so nothing more
    /// runs there under them.
    pub fn is_stale(&self) -> bool {
        self.pool.generation(self.target.computer) != self.generation
    }

    /// The digest of the settings this runtime holds.
    ///
    /// An approval card records the digest of each SSH Computer it was
    /// written for. Dispatch compares the card with the runtime it bound, so
    /// an answer can only read or write on the machine the User saw.
    pub fn settings_digest(&self) -> String {
        super::settings_digest(&self.target.config, &self.target.workspace)
    }

    /// The target this runtime was bound for: its settings and its Workspace.
    ///
    /// Dispatch asks the approval policy again with this snapshot when a rule
    /// allowed an action without a card, so the answer is judged against the
    /// machine the action would really reach.
    pub fn target(&self) -> &SshTarget {
        &self.target
    }

    /// Sets the directory this run's actions work in.
    #[must_use]
    pub fn with_working_dir(mut self, directory: impl Into<String>) -> Self {
        self.working_dir = Some(directory.into());
        self
    }

    /// The remote base directory: the run's directory, then the configured
    /// workspace, then none.
    pub fn base(&self) -> &str {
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

        format!("cd -- {} || exit $?\n{command}", quote(base))
    }

    fn keep_picture(&self, picture: Picture) {
        if let Ok(mut slot) = self.picture.lock() {
            *slot = Some(picture);
        }
    }

    /// Takes this action's hold on the Computer's pooled connection.
    ///
    /// The generation is checked before the connection is taken, and the pool
    /// checks it again, so a stale snapshot neither dials nor reads a
    /// credential.
    async fn lease(&self) -> Result<SshLease, SshError> {
        if self.is_stale() {
            return Err(SshError::Refused(CHANGED_AFTER_START.to_owned()));
        }
        self.pool.acquire(&self.target, self.generation).await
    }

    /// Opens one SFTP channel stream on the action's connection.
    ///
    /// A host that answered the handshake can still stall the channel open
    /// or the subsystem request. One setup deadline covers both, as it does
    /// in a probe, so no action waits on a silent session forever.
    async fn sftp_channel(&self, lease: &SshLease) -> Result<russh::ChannelStream<Msg>, SshError> {
        let open = async {
            let channel = match lease.connection().open_session().await {
                Ok(channel) => channel,
                Err(error) => {
                    if lease.connection().is_closed() {
                        lease.disconnect();
                    }
                    return Err(error);
                }
            };
            channel
                .request_subsystem(true, "sftp")
                .await
                .map_err(|error| {
                    if connection_error_evicts(&error) {
                        lease.disconnect();
                    }
                    SshError::Refused(format!(
                        "cannot request the SFTP subsystem: {}",
                        connection_failure_text(&error)
                    ))
                })?;

            Ok::<_, SshError>(channel.into_stream())
        };
        match tokio::time::timeout(self.pool.setup_timeout(), open).await {
            Ok(result) => result,
            Err(_) => {
                lease.disconnect();
                Err(SshError::Refused(
                    self.pool.stalled("opening the SFTP channel"),
                ))
            }
        }
    }

    /// Opens one high-level SFTP session on the action's connection.
    async fn sftp(&self, lease: &SshLease) -> Result<SftpSession, SshError> {
        let stream = self.sftp_channel(lease).await?;
        match tokio::time::timeout(
            self.pool.setup_timeout(),
            SftpSession::new_with_config(stream, self.sftp_config.clone()),
        )
        .await
        {
            Ok(Ok(session)) => Ok(session),
            Ok(Err(error)) => {
                evict_on_sftp_failure(lease, &error);
                Err(SshError::Refused(format!(
                    "the SFTP subsystem is not available: {}",
                    sftp_error_text(&error)
                )))
            }
            Err(_) => {
                lease.disconnect();
                Err(SshError::Refused(
                    self.pool.stalled("opening the SFTP session"),
                ))
            }
        }
    }

    /// Opens one raw SFTP session on the action's connection.
    ///
    /// The raw session serves the bounded operations: a directory listing
    /// reads one reply at a time so it can stop at the limit, and a write
    /// knows which failures happened before any byte left this process.
    /// Its default configuration bounds every reply packet.
    async fn raw_sftp(&self, lease: &SshLease) -> Result<RawSftpSession, SshError> {
        let stream = self.sftp_channel(lease).await?;
        let session = RawSftpSession::new_with_config(stream, self.sftp_config.clone());
        match tokio::time::timeout(self.pool.setup_timeout(), session.init()).await {
            Ok(Ok(_version)) => Ok(session),
            Ok(Err(error)) => {
                evict_on_sftp_failure(lease, &error);
                Err(SshError::Refused(format!(
                    "the SFTP subsystem is not available: {}",
                    sftp_error_text(&error)
                )))
            }
            Err(_) => {
                lease.disconnect();
                Err(SshError::Refused(
                    self.pool.stalled("opening the SFTP session"),
                ))
            }
        }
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
        let deadline = tokio::time::Instant::now() + self.timeout;
        // Waiting for a channel slot is part of the command's time limit: a
        // connection saturated by other actions must not let this one start
        // past the deadline the Run promised.
        match tokio::time::timeout_at(deadline, self.lease()).await {
            Ok(Ok(lease)) => super::exec::run(&lease, command, stdin, self.timeout, deadline).await,
            Ok(Err(error)) => ActionResult::failed(error.message().to_owned()),
            Err(_) => timed_out(format!(
                "the command did not start within {}s",
                self.timeout.as_secs_f64()
            )),
        }
    }

    async fn read_file(&self, path: &str, offset: Option<u32>, limit: Option<u32>) -> ActionResult {
        let deadline = tokio::time::Instant::now() + self.timeout;
        let acquired = tokio::time::timeout_at(deadline, self.lease()).await;
        let lease = match acquired {
            Ok(Ok(lease)) => lease,
            Ok(Err(error)) => return ActionResult::failed(error.message().to_owned()),
            Err(_) => return action_timed_out(self.timeout),
        };
        let path = self.path(path);
        let result =
            tokio::time::timeout_at(deadline, self.read_file_on(&lease, &path, offset, limit))
                .await;
        match result {
            Ok(result) => result,
            Err(_) => {
                lease.disconnect();
                action_timed_out(self.timeout)
            }
        }
    }

    /// Reads one file on the action's leased connection.
    async fn read_file_on(
        &self,
        lease: &SshLease,
        path: &str,
        offset: Option<u32>,
        limit: Option<u32>,
    ) -> ActionResult {
        let session = match self.sftp(lease).await {
            Ok(session) => session,
            Err(error) => return ActionResult::failed(error.message().to_owned()),
        };
        let metadata = match session.metadata(path).await {
            Ok(metadata) => metadata,
            Err(error) => {
                evict_on_sftp_failure(lease, &error);
                return sftp_read_failure("read", path, &error);
            }
        };
        if !metadata.is_regular() {
            return ActionResult::failed(format!("{path} is not a file"));
        }
        let length = metadata.len();
        let mut file = match session.open(path).await {
            Ok(file) => file,
            Err(error) => {
                evict_on_sftp_failure(lease, &error);
                return sftp_read_failure("read", path, &error);
            }
        };

        let mut sniff = Vec::with_capacity(BINARY_SNIFF_BYTES.min(length as usize));
        let mut reached_eof = false;
        while sniff.len() < BINARY_SNIFF_BYTES {
            let mut buf = [0_u8; 4096];
            let need = (BINARY_SNIFF_BYTES - sniff.len()).min(buf.len());
            match file.read(&mut buf[..need]).await {
                Ok(0) => {
                    reached_eof = true;
                    break;
                }
                Ok(n) => sniff.extend_from_slice(&buf[..n]),
                Err(error) => {
                    if !evict_on_sftp_io_failure(lease, &error)
                        && let Err(close_error) = file.close().await
                    {
                        evict_on_sftp_io_failure(lease, &close_error);
                    }
                    return sftp_io_failure("read", path, &error);
                }
            }
        }

        if picture_format(&sniff).is_some() {
            if offset.is_some() || limit.is_some() {
                if let Err(close_error) = file.close().await {
                    evict_on_sftp_io_failure(lease, &close_error);
                }
                return ActionResult::failed(format!(
                    "cannot use offset or limit when reading image {path}"
                ));
            }
            if length > MAX_READ_BYTES as u64 {
                if let Err(close_error) = file.close().await {
                    evict_on_sftp_io_failure(lease, &close_error);
                }
                return ActionResult::failed(format!(
                    "the image is larger than the {MAX_READ_BYTES}-byte read limit: {path}"
                ));
            }
            if !reached_eof {
                let remaining = (MAX_READ_BYTES - sniff.len()) as u64 + 1;
                if let Err(error) = (&mut file).take(remaining).read_to_end(&mut sniff).await {
                    if !evict_on_sftp_io_failure(lease, &error)
                        && let Err(close_error) = file.close().await
                    {
                        evict_on_sftp_io_failure(lease, &close_error);
                    }
                    return sftp_io_failure("read", path, &error);
                }
                if sniff.len() > MAX_READ_BYTES {
                    if let Err(close_error) = file.close().await {
                        evict_on_sftp_io_failure(lease, &close_error);
                    }
                    return ActionResult::failed(format!(
                        "the image is larger than the {MAX_READ_BYTES}-byte read limit: {path}"
                    ));
                }
            }
            if let Err(error) = file.close().await {
                evict_on_sftp_io_failure(lease, &error);
            }
            // Decoding an image and encoding its bounded JPEG are CPU-bound; keep
            // them off the Tokio worker for the action's duration.
            let encoder = self.encoder;
            let shown = path.to_owned();
            let rendered = tokio::task::spawn_blocking(move || {
                render_file(&sniff, None, length, &shown, encoder)
            })
            .await;
            let rendered = match rendered {
                Ok(rendered) => rendered,
                Err(error) => {
                    return ActionResult::failed(format!(
                        "the file could not be rendered: {error}"
                    ));
                }
            };
            return match rendered {
                Ok(FileContent::Picture { picture, text }) => {
                    self.keep_picture(picture);
                    ActionResult::succeeded(ToolOutput::full(text))
                }
                Ok(FileContent::Text(output)) => ActionResult::succeeded(output),
                Err(error) => ActionResult::failed(error),
            };
        }

        if looks_binary(&sniff) {
            if let Err(close_error) = file.close().await {
                evict_on_sftp_io_failure(lease, &close_error);
            }
            return ActionResult::failed(format!(
                "cannot read {path} as text: binary file ({length} bytes); use a script or tool to inspect it"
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
                match file.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => window.push_bytes(&buf[..n]),
                    Err(error) => {
                        if !evict_on_sftp_io_failure(lease, &error)
                            && let Err(close_error) = file.close().await
                        {
                            evict_on_sftp_io_failure(lease, &close_error);
                        }
                        return sftp_io_failure("read", path, &error);
                    }
                }
            }
        }
        if let Err(error) = file.close().await {
            evict_on_sftp_io_failure(lease, &error);
        }
        match window.finish(path) {
            Ok(output) => ActionResult::succeeded(output),
            Err(error) => ActionResult::failed(error),
        }
    }

    async fn edit_file(
        &self,
        path: &str,
        old_string: &str,
        new_string: &str,
        replace_all: bool,
    ) -> ActionResult {
        if self.is_stale() {
            return ActionResult::failed(CHANGED_AFTER_START);
        }
        if self.target.config.read_only {
            return ActionResult::failed(
                read_only_refusal("edit_file").unwrap_or("this SSH Computer is read-only"),
            );
        }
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
        let read_deadline = tokio::time::Instant::now() + self.timeout;
        let acquired = tokio::time::timeout_at(read_deadline, self.lease()).await;
        let lease = match acquired {
            Ok(Ok(lease)) => lease,
            Ok(Err(error)) => return ActionResult::failed(error.message().to_owned()),
            Err(_) => return action_timed_out(self.timeout),
        };
        let path = self.path(path);
        let read_result =
            tokio::time::timeout_at(read_deadline, self.read_editable_bytes_on(&lease, &path))
                .await;
        let (bytes, snapshot) = match read_result {
            Ok(Ok(result)) => result,
            Ok(Err(result)) => return result,
            Err(_) => {
                lease.disconnect();
                return action_timed_out(self.timeout);
            }
        };
        let edit_path = path.clone();
        let old = old_string.to_owned();
        let new = new_string.to_owned();
        // Run literal replacement off the Tokio worker, matching `read_file`.
        let edited = match tokio::task::spawn_blocking(move || {
            apply_text_edit(&bytes, &edit_path, &old, &new, replace_all)
        })
        .await
        {
            Ok(Ok(edited)) => edited,
            Ok(Err(error)) => return ActionResult::failed(error),
            Err(error) => return ActionResult::failed(format!("cannot edit {path}: {error}")),
        };
        let write_deadline = tokio::time::Instant::now() + self.timeout;
        let write_result = tokio::time::timeout_at(
            write_deadline,
            self.replace_edited_path(&lease, &path, edited.updated.as_bytes(), snapshot),
        )
        .await;
        match write_result {
            Ok(Ok(())) => ActionResult::succeeded(ToolOutput::full(edited.confirmation(&path))),
            Ok(Err(ByteError::Lost(message))) => unknown(message),
            Ok(Err(ByteError::TimedOut(message))) => timed_out(message),
            Ok(Err(error)) => ActionResult::failed(error.to_string()),
            Err(_) => {
                lease.disconnect();
                unknown(write_timed_out_text(self.timeout))
            }
        }
    }

    async fn read_editable_bytes_on(
        &self,
        lease: &SshLease,
        path: &str,
    ) -> Result<(Vec<u8>, SshEditSnapshot), ActionResult> {
        let session = self
            .sftp(lease)
            .await
            .map_err(|error| ActionResult::failed(error.message().to_owned()))?;
        let metadata = session.metadata(path).await.map_err(|error| {
            evict_on_sftp_failure(lease, &error);
            sftp_read_failure("read", path, &error)
        })?;
        if !metadata.is_regular() {
            return Err(ActionResult::failed(format!("{path} is not a file")));
        }
        if metadata.len() > MAX_READ_BYTES as u64 {
            return Err(ActionResult::failed(format!(
                "the file is larger than {MAX_READ_BYTES} bytes"
            )));
        }
        let mut file = session.open(path).await.map_err(|error| {
            evict_on_sftp_failure(lease, &error);
            sftp_read_failure("read", path, &error)
        })?;
        let handle_meta = match file.metadata().await {
            Ok(meta) => meta,
            Err(error) => {
                if !evict_on_sftp_failure(lease, &error)
                    && let Err(close_error) = file.close().await
                {
                    evict_on_sftp_io_failure(lease, &close_error);
                }
                return Err(sftp_read_failure("read", path, &error));
            }
        };
        if !handle_meta.is_regular() {
            if let Err(close_error) = file.close().await {
                evict_on_sftp_io_failure(lease, &close_error);
            }
            return Err(ActionResult::failed(format!("{path} is not a file")));
        }
        if handle_meta.len() > MAX_READ_BYTES as u64 {
            if let Err(close_error) = file.close().await {
                evict_on_sftp_io_failure(lease, &close_error);
            }
            return Err(ActionResult::failed(format!(
                "the file is larger than {MAX_READ_BYTES} bytes"
            )));
        }
        let snapshot = SshEditSnapshot {
            size: handle_meta.size,
            mtime: handle_meta.mtime,
            permissions: handle_meta.permissions.map(|perms| perms & 0o777),
        };
        let mut bytes = Vec::new();
        if let Err(error) = (&mut file)
            .take(MAX_READ_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .await
        {
            if !evict_on_sftp_io_failure(lease, &error)
                && let Err(close_error) = file.close().await
            {
                evict_on_sftp_io_failure(lease, &close_error);
            }
            return Err(sftp_io_failure("read", path, &error));
        }
        if let Err(error) = file.close().await {
            evict_on_sftp_io_failure(lease, &error);
        }
        if bytes.len() > MAX_READ_BYTES {
            return Err(ActionResult::failed(format!(
                "the file is larger than {MAX_READ_BYTES} bytes"
            )));
        }
        Ok((bytes, snapshot))
    }

    /// Commits an edited file over SFTP: verifies the read-time `(size, mtime)`
    /// fingerprint, resolves a remote symlink to its target so atomic rename
    /// preserves the symlink, writes a sibling temporary file with preserved
    /// permissions, re-verifies the target, and atomically replaces it via
    /// `posix-rename@openssh.com`. Falls back to an in-place overwrite (never
    /// recreating a deleted file) if symlink resolution fails or the server
    /// refuses `posix_rename` with `OpUnsupported`/`PermissionDenied` or
    /// refuses sibling temp creation with `PermissionDenied`.
    async fn replace_edited_path(
        &self,
        lease: &SshLease,
        path: &str,
        bytes: &[u8],
        snapshot: SshEditSnapshot,
    ) -> Result<(), ByteError> {
        let session = self
            .raw_sftp(lease)
            .await
            .map_err(|error| ByteError::Failed(error.message().to_owned()))?;
        verify_ssh_edit_target(lease, &session, path, snapshot).await?;

        // Resolve a remote symlink before creating a sibling temp file and
        // calling `posix_rename`, so atomic replacement updates the real target
        // instead of replacing the symlink itself with a detached regular file.
        let commit_path = match session.lstat(path).await {
            Ok(reply) if reply.attrs.is_symlink() => match session.realpath(path).await {
                Ok(name) => match name.files.first().map(|entry| entry.filename.clone()) {
                    Some(resolved) if !resolved.is_empty() => resolved,
                    _ => {
                        return write_edited_in_place(lease, &session, path, bytes, snapshot).await;
                    }
                },
                Err(error) => {
                    if evict_on_sftp_failure(lease, &error) {
                        return Err(byte_refusal("edit", path, &error));
                    }
                    return write_edited_in_place(lease, &session, path, bytes, snapshot).await;
                }
            },
            Ok(_) => path.to_owned(),
            Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => {
                return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
            }
            Err(error) => {
                if evict_on_sftp_failure(lease, &error) {
                    return Err(byte_refusal("edit", path, &error));
                }
                return write_edited_in_place(lease, &session, path, bytes, snapshot).await;
            }
        };

        let tmp_path = sibling_temp_path(&commit_path);
        let mut tmp_attrs = FileAttributes::empty();
        if let Some(perms) = snapshot.permissions {
            tmp_attrs.permissions = Some(perms);
        }
        let tmp_handle = match session
            .open(
                &tmp_path,
                OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
                tmp_attrs.clone(),
            )
            .await
        {
            Ok(opened) => opened.handle,
            Err(SftpError::Status(status))
                if status.status_code == StatusCode::PermissionDenied =>
            {
                return write_edited_in_place(lease, &session, &commit_path, bytes, snapshot).await;
            }
            Err(error) => {
                evict_on_sftp_failure(lease, &error);
                return Err(byte_refusal("edit", path, &error));
            }
        };

        let mut offset = 0u64;
        for chunk in bytes.chunks(MAX_SFTP_WRITE) {
            if let Err(error) = session
                .write(tmp_handle.clone(), offset, chunk.to_vec())
                .await
            {
                if !evict_on_sftp_failure(lease, &error) {
                    let _ = session.close(tmp_handle).await;
                    let _ = session.remove(&tmp_path).await;
                }
                return Err(byte_refusal("edit", path, &error));
            }
            offset += chunk.len() as u64;
        }
        if snapshot.permissions.is_some()
            && let Err(error) = session.fsetstat(tmp_handle.clone(), tmp_attrs).await
            && evict_on_sftp_failure(lease, &error)
        {
            return Err(byte_refusal("edit", path, &error));
        }
        if let Err(error) = session.close(tmp_handle).await {
            if !evict_on_sftp_failure(lease, &error) {
                let _ = session.remove(&tmp_path).await;
            }
            return Err(byte_refusal("edit", path, &error));
        }

        if let Err(error) = verify_ssh_edit_target(lease, &session, &commit_path, snapshot).await {
            if !matches!(error, ByteError::Lost(_) | ByteError::TimedOut(_)) {
                let _ = session.remove(&tmp_path).await;
            }
            return Err(error);
        }

        match session.posix_rename(&tmp_path, &commit_path).await {
            Ok(_) => Ok(()),
            Err(SftpError::Status(status))
                if matches!(
                    status.status_code,
                    StatusCode::OpUnsupported | StatusCode::PermissionDenied
                ) =>
            {
                let _ = session.remove(&tmp_path).await;
                write_edited_in_place(lease, &session, &commit_path, bytes, snapshot).await
            }
            Err(error) => {
                if !evict_on_sftp_failure(lease, &error) {
                    let _ = session.remove(&tmp_path).await;
                }
                Err(byte_after_send("edit", path, &error))
            }
        }
    }

    async fn write_file(&self, path: &str, content: &str, append: bool) -> ActionResult {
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
        let deadline = tokio::time::Instant::now() + self.timeout;
        let acquired = tokio::time::timeout_at(deadline, self.lease()).await;
        let lease = match acquired {
            Ok(Ok(lease)) => lease,
            Ok(Err(error)) => return ActionResult::failed(error.message().to_owned()),
            // The deadline ended the action before it could lease the
            // connection; the write is still reported like every other
            // timed-out write, whose outcome is unknown.
            Err(_) => return unknown(write_timed_out_text(self.timeout)),
        };
        let path = self.path(path);
        let result = tokio::time::timeout_at(
            deadline,
            self.write_path(&lease, &path, content.as_bytes(), append),
        )
        .await;
        match result {
            Ok(Ok(())) => {
                let verb = if append { "appended" } else { "wrote" };
                ActionResult::succeeded(ToolOutput::full(format!(
                    "{verb} {} bytes to {path}",
                    content.len()
                )))
            }
            Ok(Err(ByteError::Lost(message))) => unknown(message),
            Ok(Err(ByteError::TimedOut(message))) => timed_out(message),
            Ok(Err(error)) => ActionResult::failed(error.to_string()),
            Err(_) => {
                lease.disconnect();
                // The deadline ended the action while a write request may
                // already have reached the host, so whether the bytes landed
                // is unknown.
                unknown(write_timed_out_text(self.timeout))
            }
        }
    }

    /// Writes one file over a raw SFTP session on the action's connection.
    ///
    /// The error says what is known about the bytes: a failure before the
    /// file is even opened is definite, while a lost connection after the
    /// first write request leaves their fate unknown.
    async fn write_path(
        &self,
        lease: &SshLease,
        path: &str,
        bytes: &[u8],
        append: bool,
    ) -> Result<(), ByteError> {
        let session = self
            .raw_sftp(lease)
            .await
            .map_err(|error| ByteError::Failed(error.message().to_owned()))?;
        create_parents(lease, &session, path).await?;
        let flags = if append {
            OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::APPEND
        } else {
            OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE
        };
        let handle = session
            .open(path, flags, FileAttributes::empty())
            .await
            // The request that creates or truncates the file left this
            // process, so a lost answer leaves its side effect unknown; a
            // status the host answered with is still a definite failure.
            .map_err(|error| {
                evict_on_sftp_failure(lease, &error);
                byte_after_send("write", path, &error)
            })?
            .handle;
        let mut offset = if append {
            match session.fstat(handle.clone()).await {
                Ok(attrs) => attrs.attrs.size.unwrap_or(0),
                Err(error) => {
                    if !evict_on_sftp_failure(lease, &error)
                        && let Err(close_error) = session.close(handle).await
                    {
                        evict_on_sftp_failure(lease, &close_error);
                    }
                    return Err(byte_after_send("write", path, &error));
                }
            }
        } else {
            0
        };
        for chunk in bytes.chunks(MAX_SFTP_WRITE) {
            match session.write(handle.clone(), offset, chunk.to_vec()).await {
                Ok(_) => offset += chunk.len() as u64,
                Err(error) => {
                    if !evict_on_sftp_failure(lease, &error)
                        && let Err(close_error) = session.close(handle).await
                    {
                        evict_on_sftp_failure(lease, &close_error);
                    }
                    return Err(byte_after_send("write", path, &error));
                }
            }
        }
        session.close(handle).await.map_err(|error| {
            evict_on_sftp_failure(lease, &error);
            byte_after_send("write", path, &error)
        })?;

        Ok(())
    }

    async fn list_files(&self, path: &str) -> ActionResult {
        let deadline = tokio::time::Instant::now() + self.timeout;
        let acquired = tokio::time::timeout_at(deadline, self.lease()).await;
        let lease = match acquired {
            Ok(Ok(lease)) => lease,
            Ok(Err(error)) => return ActionResult::failed(error.message().to_owned()),
            Err(_) => return action_timed_out(self.timeout),
        };
        let path = self.path(path);
        let result = tokio::time::timeout_at(deadline, self.list_files_on(&lease, &path)).await;
        match result {
            Ok(result) => result,
            Err(_) => {
                lease.disconnect();
                action_timed_out(self.timeout)
            }
        }
    }

    /// Lists one directory on the action's leased connection.
    async fn list_files_on(&self, lease: &SshLease, path: &str) -> ActionResult {
        let session = match self.raw_sftp(lease).await {
            Ok(session) => session,
            Err(error) => return ActionResult::failed(error.message().to_owned()),
        };
        let handle = match session.opendir(path).await {
            Ok(handle) => handle.handle,
            Err(error) => {
                evict_on_sftp_failure(lease, &error);
                return sftp_read_failure("list", path, &error);
            }
        };
        let mut lines = Vec::new();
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
                    if !evict_on_sftp_failure(lease, &error)
                        && let Err(close_error) = session.close(handle).await
                    {
                        evict_on_sftp_failure(lease, &close_error);
                    }
                    return sftp_read_failure("list", path, &error);
                }
            }
        }
        // A listing already gathered stays readable even if the close fails.
        if let Err(error) = session.close(handle).await {
            evict_on_sftp_failure(lease, &error);
        }
        lines.sort();
        if lines.is_empty() {
            lines.push("(empty)".to_owned());
        }

        ActionResult::succeeded(truncate(lines.join("\n")))
    }

    /// Reads one File's bytes on the action's leased connection.
    async fn read_bytes_on(&self, lease: &SshLease, path: &str) -> Result<Vec<u8>, ByteError> {
        let session = self
            .sftp(lease)
            .await
            .map_err(|error| ByteError::Failed(error.message().to_owned()))?;
        let metadata = session.metadata(path).await.map_err(|error| {
            evict_on_sftp_failure(lease, &error);
            byte_read_error("read", path, &error)
        })?;
        // The source of a transfer is a plain file: a directory or a device
        // could stream without end or block forever. The metadata follows a
        // symbolic link, so a link is judged by what it points at.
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
        if metadata.len() > neha::file::MAX_TRANSFER_BYTES {
            return Err(too_large());
        }
        let mut file = session.open(path).await.map_err(|error| {
            evict_on_sftp_failure(lease, &error);
            byte_read_error("read", path, &error)
        })?;
        let mut bytes = Vec::new();
        // One byte past the limit proves an oversized file even when the host
        // under-reported its size, without unbounded reading.
        let read = (&mut file)
            .take(neha::file::MAX_TRANSFER_BYTES + 1)
            .read_to_end(&mut bytes)
            .await;
        if let Err(error) = read {
            if !evict_on_sftp_io_failure(lease, &error)
                && let Err(close_error) = file.close().await
            {
                evict_on_sftp_io_failure(lease, &close_error);
            }
            return Err(byte_read_io_error("read", path, &error));
        }
        if let Err(error) = file.close().await {
            evict_on_sftp_io_failure(lease, &error);
        }
        if bytes.len() as u64 > neha::file::MAX_TRANSFER_BYTES {
            return Err(too_large());
        }

        Ok(bytes)
    }
}

impl ComputerRuntime for SshRuntime {
    // The trait promises a `Send` future; `async fn` would not state that.
    #[allow(clippy::manual_async_fn)]
    fn execute(&self, action: Action) -> impl std::future::Future<Output = ActionResult> + Send {
        async move {
            match action {
                Action::Shell { command } => self.shell(&command).await,
                Action::ReadFile {
                    path,
                    offset,
                    limit,
                } => self.read_file(&path, offset, limit).await,
                Action::WriteFile { path, content } => {
                    self.write_file(&path, &content, false).await
                }
                Action::AppendFile { path, content } => {
                    self.write_file(&path, &content, true).await
                }
                Action::EditFile {
                    path,
                    old_string,
                    new_string,
                    replace_all,
                } => {
                    self.edit_file(&path, &old_string, &new_string, replace_all)
                        .await
                }
                Action::ListFiles { path } => self.list_files(&path).await,
                Action::RunScript {
                    content, arguments, ..
                } => self.run_script(&content, &arguments).await,
                Action::Screen { .. } => {
                    ActionResult::failed("this Computer has no screen for a run to act on")
                }
                Action::Document { operation } => {
                    let input = match operation {
                        neha::computer::DocumentOperation::Render { input, .. }
                        | neha::computer::DocumentOperation::Convert { input, .. }
                        | neha::computer::DocumentOperation::Recalculate { input, .. } => input,
                    };
                    ActionResult::failed(format!(
                        "cannot run a document tool on an SSH Computer for \"{input}\": the document engine is unavailable over SSH; verify structure with Python on that host instead."
                    ))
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
            let deadline = tokio::time::Instant::now() + self.timeout;
            let acquired = tokio::time::timeout_at(deadline, self.lease()).await;
            let lease = match acquired {
                Ok(Ok(lease)) => lease,
                Ok(Err(error)) => return Err(ByteError::Failed(error.message().to_owned())),
                Err(_) => return Err(ByteError::TimedOut(action_timed_out_text(self.timeout))),
            };
            let result = tokio::time::timeout_at(deadline, self.read_bytes_on(&lease, &path)).await;
            match result {
                Ok(result) => result,
                Err(_) => {
                    lease.disconnect();
                    Err(ByteError::TimedOut(action_timed_out_text(self.timeout)))
                }
            }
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
            if bytes.len() as u64 > neha::file::MAX_TRANSFER_BYTES {
                return Err(too_large());
            }
            let deadline = tokio::time::Instant::now() + self.timeout;
            let acquired = tokio::time::timeout_at(deadline, self.lease()).await;
            let lease = match acquired {
                Ok(Ok(lease)) => lease,
                Ok(Err(error)) => return Err(ByteError::Failed(error.message().to_owned())),
                Err(_) => return Err(ByteError::Lost(write_timed_out_text(self.timeout))),
            };
            let result =
                tokio::time::timeout_at(deadline, self.write_path(&lease, &path, &bytes, false))
                    .await;
            match result {
                Ok(result) => result,
                Err(_) => {
                    lease.disconnect();
                    // A transfer write may have sent bytes before its deadline
                    // ended the action, so the outcome is unknown, not a timeout.
                    Err(ByteError::Lost(write_timed_out_text(self.timeout)))
                }
            }
        }
    }
}

/// Error returned when an edited file changed or vanished between reading its
/// bytes and committing the replacement.
const EDIT_CONFLICT_ERROR: &str = "the file changed while editing; read it again and retry";

/// Metadata snapshot captured from `fstat` on the open SFTP read handle.
#[derive(Clone, Copy, Debug)]
struct SshEditSnapshot {
    size: Option<u64>,
    mtime: Option<u32>,
    permissions: Option<u32>,
}

/// Generates a unique same-directory temporary path for SFTP atomic edits.
fn sibling_temp_path(path: &str) -> String {
    let name = format!(".neha-edit-{}.tmp", neha::id::Id::new());
    match path.rfind('/') {
        Some(0) => format!("/{name}"),
        Some(index) => format!("{}/{name}", &path[..index]),
        None => name,
    }
}

/// Verifies the target file still exists and its `(size, mtime)` matches the
/// snapshot captured on the read handle.
async fn verify_ssh_edit_target(
    lease: &SshLease,
    session: &RawSftpSession,
    path: &str,
    snapshot: SshEditSnapshot,
) -> Result<(), ByteError> {
    let attrs = match session.stat(path).await {
        Ok(reply) => reply.attrs,
        Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => {
            return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
        }
        Err(error) => {
            evict_on_sftp_failure(lease, &error);
            return Err(byte_refusal("edit", path, &error));
        }
    };
    if !attrs.is_regular() {
        return Err(ByteError::Failed(format!("{path} is not a file")));
    }
    if (snapshot.size.is_some() && attrs.size != snapshot.size)
        || (snapshot.mtime.is_some() && attrs.mtime != snapshot.mtime)
    {
        return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
    }
    Ok(())
}

/// In-place SFTP edit fallback when `posix-rename@openssh.com` is unsupported
/// or sibling temp creation is denied. Re-checks the target fingerprint and
/// opens without `OpenFlags::CREATE` so a deleted file is never recreated.
async fn write_edited_in_place(
    lease: &SshLease,
    session: &RawSftpSession,
    path: &str,
    bytes: &[u8],
    snapshot: SshEditSnapshot,
) -> Result<(), ByteError> {
    verify_ssh_edit_target(lease, session, path, snapshot).await?;
    let handle = match session
        .open(
            path,
            OpenFlags::WRITE | OpenFlags::TRUNCATE,
            FileAttributes::empty(),
        )
        .await
    {
        Ok(opened) => opened.handle,
        Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => {
            return Err(ByteError::Failed(EDIT_CONFLICT_ERROR.to_owned()));
        }
        Err(error) => {
            evict_on_sftp_failure(lease, &error);
            return Err(byte_after_send("edit", path, &error));
        }
    };
    let mut offset = 0u64;
    for chunk in bytes.chunks(MAX_SFTP_WRITE) {
        if let Err(error) = session.write(handle.clone(), offset, chunk.to_vec()).await {
            if !evict_on_sftp_failure(lease, &error)
                && let Err(close_error) = session.close(handle).await
            {
                evict_on_sftp_failure(lease, &close_error);
            }
            return Err(byte_after_send("edit", path, &error));
        }
        offset += chunk.len() as u64;
    }
    session.close(handle).await.map_err(|error| {
        evict_on_sftp_failure(lease, &error);
        byte_after_send("edit", path, &error)
    })?;
    Ok(())
}

/// The refusal of a file that exceeds one transfer's limit.
fn too_large() -> ByteError {
    ByteError::Failed(format!(
        "the file is larger than {} bytes",
        neha::file::MAX_TRANSFER_BYTES
    ))
}

/// Quotes one POSIX shell word.
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Creates each parent directory of a written file, ignoring those that exist.
///
/// Protocol status refusals (such as an already-existing parent) are ignored so
/// `open` reports the authoritative path error, while a timeout or lost
/// transport evicts the connection and aborts immediately instead of burning
/// one timeout per path segment.
async fn create_parents(
    lease: &SshLease,
    session: &RawSftpSession,
    path: &str,
) -> Result<(), ByteError> {
    for directory in parent_directories(path) {
        if let Err(error) = session.stat(&directory).await {
            if evict_on_sftp_failure(lease, &error) {
                return Err(byte_after_send("write", path, &error));
            }
            if let Err(error) = session.mkdir(&directory, FileAttributes::empty()).await
                && evict_on_sftp_failure(lease, &error)
            {
                return Err(byte_after_send("write", path, &error));
            }
        }
    }
    Ok(())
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

/// Whether a transport failure means the connection itself became unusable.
///
/// A status the host answered with (a refused request or a channel it could
/// not open) belongs to a healthy connection; every other error ended or
/// stalled the transport.
fn connection_error_evicts(error: &russh::Error) -> bool {
    !matches!(
        error,
        russh::Error::ChannelOpenFailure(_) | russh::Error::RequestDenied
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
    if status_lost_the_connection(error) {
        return ByteError::Lost(format!(
            "the SSH connection was lost while trying to {action} {path}"
        ));
    }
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

/// What one SFTP failure says about a read-only action's outcome.
enum SftpFailure {
    /// The host answered the request and refused it.
    Failed,
    /// The request ran past its own deadline.
    TimedOut,
    /// The connection ended around the request, so nothing more is known.
    Lost,
}

/// Sorts one SFTP failure into the outcome its action reports.
fn classify_sftp_error(error: &SftpError) -> SftpFailure {
    if status_lost_the_connection(error) {
        return SftpFailure::Lost;
    }
    match error {
        SftpError::Status(_) | SftpError::Limited(_) => SftpFailure::Failed,
        SftpError::Timeout => SftpFailure::TimedOut,
        SftpError::IO(_) | SftpError::UnexpectedPacket | SftpError::UnexpectedBehavior(_) => {
            SftpFailure::Lost
        }
    }
}

/// Evicts the action's connection when an SFTP failure means its session is
/// unusable, returning whether it evicted.
///
/// The library's own per-request timeout can fire before the action's time
/// limit. Without eviction the action would answer a timeout while the dead
/// connection stayed cached for the next action. A status the host answered
/// with is a healthy session refusing the request, so it leaves the
/// connection cached.
fn evict_on_sftp_failure(lease: &SshLease, error: &SftpError) -> bool {
    if matches!(
        classify_sftp_error(error),
        SftpFailure::TimedOut | SftpFailure::Lost
    ) {
        lease.disconnect();
        return true;
    }
    false
}

/// Evicts the action's connection when a byte-read failure lost its session,
/// returning whether it evicted.
///
/// A byte-read error that carries no protocol status is the stream ending or
/// timing out; either leaves the connection unusable.
fn evict_on_sftp_io_failure(lease: &SshLease, error: &std::io::Error) -> bool {
    if let Some(inner) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<SftpError>())
    {
        evict_on_sftp_failure(lease, inner)
    } else {
        lease.disconnect();
        true
    }
}

/// Renders one SFTP failure of a read-only file action.
///
/// A status the host answered with is a definite failure; a request that ran
/// out of time is a timeout; a connection that ended leaves the action unknown,
/// as the spec requires for an action whose connection ended mid-flight.
fn sftp_read_failure(verb: &str, path: &str, error: &SftpError) -> ActionResult {
    match classify_sftp_error(error) {
        SftpFailure::Failed => {
            ActionResult::failed(format!("cannot {verb} {path}: {}", sftp_error_text(error)))
        }
        SftpFailure::TimedOut => timed_out(format!("cannot {verb} {path}: the request timed out")),
        SftpFailure::Lost => unknown(format!(
            "the SSH connection was lost while trying to {verb} {path}"
        )),
    }
}

/// Renders one SFTP failure of a read that arrived as an [`std::io::Error`].
///
/// The high-level file type puts the host's own status message into that
/// error's text, so only an error that still carries its protocol status is
/// sorted by that status; everything else is a lost connection.
fn sftp_io_failure(verb: &str, path: &str, error: &std::io::Error) -> ActionResult {
    if let Some(inner) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<SftpError>())
    {
        return sftp_read_failure(verb, path, inner);
    }
    if error.kind() == std::io::ErrorKind::TimedOut {
        return timed_out(format!("cannot {verb} {path}: the request timed out"));
    }

    unknown(format!(
        "the SSH connection was lost while trying to {verb} {path}"
    ))
}

/// Builds the result of an action whose outcome never came back.
fn unknown(message: impl Into<String>) -> ActionResult {
    let message = message.into();
    ActionResult {
        status: ActionStatus::Unknown,
        output: ToolOutput::full(message.clone()),
        error: Some(message),
        usage: Box::new(neha::usage::Usage::default()),
    }
}

/// Builds the result of an action that ran past its time limit.
fn timed_out(message: impl Into<String>) -> ActionResult {
    let message = message.into();
    ActionResult {
        status: ActionStatus::TimedOut,
        output: ToolOutput::full(message.clone()),
        error: Some(message),
        usage: Box::new(neha::usage::Usage::default()),
    }
}

/// The sentence an SFTP action answers when it runs past the action's limit.
fn action_timed_out_text(timeout: Duration) -> String {
    format!(
        "the file action did not finish within {}s",
        timeout.as_secs_f64()
    )
}

/// The result of an SFTP action that ran past the action's limit.
fn action_timed_out(timeout: Duration) -> ActionResult {
    timed_out(action_timed_out_text(timeout))
}

/// The sentence a write action answers when its whole-action limit ends it.
///
/// A write may already have sent bytes, so the sentence never claims nothing
/// happened.
fn write_timed_out_text(timeout: Duration) -> String {
    format!(
        "the file action did not finish within {}s; whether the bytes arrived is unknown",
        timeout.as_secs_f64()
    )
}
