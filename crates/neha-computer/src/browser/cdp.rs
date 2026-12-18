//! A minimal CDP client over Chromium's `--remote-debugging-pipe`.
//!
//! The Hosted browser is launched with two anonymous pipes inherited as file
//! descriptors 3 (Chrome reads commands) and 4 (Chrome writes responses). Only
//! the parent daemon holds the other ends, so no loopback port exists for
//! another process in the Worker container to race or intercept. This module
//! speaks browser-level JSON-RPC over that pipe, attaches one page target with
//! `Target.attachToTarget { flatten: true }`, and routes page commands with
//! the returned `sessionId`. It keeps no event buffer: every event is dropped
//! as soon as it is parsed, so an event flood cannot grow memory.

#![cfg_attr(not(unix), allow(dead_code))]
// FFI: anonymous pipes, descriptor flags, and non-blocking `AsyncFd` I/O use
// Unix `libc` and raw-fd ownership APIs.
#![cfg_attr(unix, allow(unsafe_code))]

#[cfg(unix)]
use std::fmt::Write as _;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use zeroize::Zeroizing;

/// The largest CDP message this client reads or sends.
///
/// A normal page event or script result is far smaller; a larger message is a
/// sign the target is flooding the pipe, and dropping the connection is safer
/// than buffering it.
pub const MAX_CDP_MESSAGE_BYTES: usize = 2 * 1024 * 1024;

/// How long one CDP command waits for its matching response.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(8);

/// One open page target as `Target.getTargets` describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageTarget {
    /// The DevTools target identifier.
    pub id: String,
    /// The document title Chromium currently knows.
    pub title: String,
    /// The document URL Chromium currently knows.
    pub url: String,
}

#[derive(Deserialize)]
struct RawTarget {
    #[serde(rename = "targetId")]
    id: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
}

#[derive(Deserialize)]
struct RawTargetList {
    #[serde(rename = "targetInfos", default)]
    targets: Vec<RawTarget>,
}

/// What one CDP command failure means.
#[derive(Debug)]
pub enum CdpError {
    /// The pipe closed, a frame was too large, or JSON was malformed.
    Transport(String),
    /// No matching response arrived before the deadline; the pipe stays usable.
    Timeout,
    /// The command bytes were not fully written before the deadline; the pipe
    /// may hold a partial frame and is poisoned with the connection.
    SendTimeout,
    /// Chromium answered with a protocol error object.
    Command {
        /// The CDP error code.
        code: i64,
        /// The CDP error message, bounded to a short readable line.
        message: String,
    },
    /// The page evaluated the script and it threw; the connection is healthy.
    Script(String),
}

impl std::fmt::Display for CdpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(message) => formatter.write_str(message),
            Self::Timeout => formatter.write_str("timed out"),
            Self::SendTimeout => formatter.write_str("timed out sending the command"),
            Self::Command { code, message } => write!(formatter, "CDP error {code}: {message}"),
            Self::Script(message) => formatter.write_str(message),
        }
    }
}

impl CdpError {
    /// Whether the error says the execution context no longer exists.
    ///
    /// A navigation or renderer replacement destroys the isolated world; the
    /// caller turns that into a recoverable stale snapshot or a fresh context.
    #[must_use]
    pub fn context_lost(&self) -> bool {
        let Self::Command { message, .. } = self else {
            return false;
        };
        let message = message.to_ascii_lowercase();
        message.contains("cannot find context")
            || message.contains("execution context was destroyed")
            || message.contains("no execution context")
            || message.contains("inspected target navigated")
            || message.contains("target closed")
            || message.contains("session with given id not found")
    }

    /// Whether the error is a connection problem rather than a CDP command one.
    ///
    /// A timeout is left out: the pipe may still be healthy and a later
    /// response is matched by its request id.
    #[must_use]
    pub fn is_connection(&self) -> bool {
        matches!(self, Self::Transport(_) | Self::SendTimeout)
    }

    /// Whether the error should be reported as CDP unavailability.
    #[must_use]
    pub fn is_transport(&self) -> bool {
        matches!(self, Self::Transport(_) | Self::Timeout | Self::SendTimeout)
    }
}

/// The parent ends of the anonymous pipes passed to one Chromium.
///
/// The child ends stay in this value only until `release_child` runs after a
/// successful spawn; the parent writes commands into `commands` and reads
/// responses from `responses`.
pub struct BrowserPipes {
    #[cfg(unix)]
    commands: std::os::fd::OwnedFd,
    #[cfg(unix)]
    responses: std::os::fd::OwnedFd,
    #[cfg(unix)]
    child_commands: Option<std::os::fd::OwnedFd>,
    #[cfg(unix)]
    child_responses: Option<std::os::fd::OwnedFd>,
    #[cfg(not(unix))]
    _unavailable: (),
}

#[cfg(unix)]
fn anonymous_pipe() -> Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd), String> {
    use std::os::fd::FromRawFd as _;

    let mut fds = [0i32; 2];
    // Linux and Android can create both ends atomically close-on-exec. Other
    // Unix systems (macOS, the BSDs, iOS) have no `pipe2`, so create the pipe
    // and set `FD_CLOEXEC` on each end below.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let created = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let created = unsafe { libc::pipe(fds.as_mut_ptr()) };
    if created != 0 {
        return Err(format!(
            "the browser DevTools pipe could not be built: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: both descriptors were just created and are owned here.
    let read = unsafe { std::os::fd::OwnedFd::from_raw_fd(fds[0]) };
    let write = unsafe { std::os::fd::OwnedFd::from_raw_fd(fds[1]) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        set_cloexec(&read).map_err(|error| {
            format!("the browser DevTools pipe could not be marked close-on-exec: {error}")
        })?;
        set_cloexec(&write).map_err(|error| {
            format!("the browser DevTools pipe could not be marked close-on-exec: {error}")
        })?;
    }
    Ok((read, write))
}

/// Marks one owned descriptor close-on-exec on Unix systems without `pipe2`.
///
/// The caller still owns `fd`; if this returns an error the descriptor is
/// closed by its [`std::os::fd::OwnedFd`] when the caller returns.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn set_cloexec(fd: &std::os::fd::OwnedFd) -> std::io::Result<()> {
    use std::os::fd::AsRawFd as _;

    let raw = fd.as_raw_fd();
    // SAFETY: `raw` is an open descriptor owned by `fd`; F_GETFD only reads
    // its descriptor flags.
    let flags = unsafe { libc::fcntl(raw, libc::F_GETFD) };
    if flags == -1 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: F_SETFD updates only the descriptor flags of this open fd.
    if unsafe { libc::fcntl(raw, libc::F_SETFD, flags | libc::FD_CLOEXEC) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

impl BrowserPipes {
    /// Builds the pipe pair and installs the fd 3/fd 4 inheritance on a
    /// Chromium command.
    ///
    /// Chromium accepts real anonymous pipes on these descriptors; a
    /// bidirectional socket pair is not treated as the debugging pipe. The
    /// caller must spawn the command before calling [`Self::release_child`] or
    /// dropping the spawned child; a failed spawn drops the ends whole.
    ///
    /// # Errors
    ///
    /// Returns a readable error when the platform or pipe cannot be built.
    #[cfg(unix)]
    pub fn configure(process: &mut tokio::process::Command) -> Result<Self, String> {
        use std::os::fd::AsRawFd as _;

        let (child_commands, commands) = anonymous_pipe()?;
        let (responses, child_responses) = anonymous_pipe()?;
        let read_fd = child_commands.as_raw_fd();
        let write_fd = child_responses.as_raw_fd();
        // SAFETY: the closure runs between fork and exec and only performs
        // async-signal-safe fcntl/dup2/close calls on file descriptors owned
        // by the child ends, which stay open until after spawn.
        unsafe {
            process.pre_exec(move || {
                let read = libc::fcntl(read_fd, libc::F_DUPFD_CLOEXEC, 10);
                if read < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let write = libc::fcntl(write_fd, libc::F_DUPFD_CLOEXEC, 10);
                if write < 0 {
                    let error = std::io::Error::last_os_error();
                    libc::close(read);
                    return Err(error);
                }
                let read_ok = libc::dup2(read, 3) >= 0;
                let read_error = if read_ok {
                    None
                } else {
                    Some(std::io::Error::last_os_error())
                };
                let write_ok = read_ok && libc::dup2(write, 4) >= 0;
                let write_error = if write_ok {
                    None
                } else {
                    Some(std::io::Error::last_os_error())
                };
                libc::close(read);
                libc::close(write);
                // dup2 clears FD_CLOEXEC on 3 and 4, so Chromium inherits
                // exactly the two anonymous pipe ends.
                match read_error.or(write_error) {
                    Some(error) => Err(error),
                    None => Ok(()),
                }
            });
        }
        Ok(Self {
            commands,
            responses,
            child_commands: Some(child_commands),
            child_responses: Some(child_responses),
        })
    }

    /// A platform without the Hosted desktop has no pipe.
    ///
    /// # Errors
    ///
    /// Always returns the platform refusal.
    #[cfg(not(unix))]
    pub fn configure(_process: &mut tokio::process::Command) -> Result<Self, String> {
        Err("the browser DevTools pipe is available on Unix only".to_owned())
    }

    /// Drops the parent's copies of the child ends after a successful spawn.
    #[cfg(unix)]
    pub fn release_child(&mut self) {
        self.child_commands = None;
        self.child_responses = None;
    }

    /// A platform without the Hosted desktop has no pipe.
    #[cfg(not(unix))]
    pub fn release_child(&mut self) {}

    /// Builds pipes from already-connected parent ends, for a test.
    #[cfg(all(unix, test))]
    #[must_use]
    pub(crate) fn from_std(
        commands: std::os::unix::net::UnixStream,
        responses: std::os::unix::net::UnixStream,
    ) -> Self {
        use std::os::fd::{FromRawFd as _, IntoRawFd as _};

        Self {
            // SAFETY: the streams hand over their owned descriptors.
            commands: unsafe { std::os::fd::OwnedFd::from_raw_fd(commands.into_raw_fd()) },
            // SAFETY: the streams hand over their owned descriptors.
            responses: unsafe { std::os::fd::OwnedFd::from_raw_fd(responses.into_raw_fd()) },
            child_commands: None,
            child_responses: None,
        }
    }

    /// Converts the parent ends into a non-blocking async client.
    ///
    /// # Errors
    ///
    /// Returns a readable error when the descriptors cannot join the reactor.
    #[cfg_attr(not(unix), allow(unused_mut))]
    pub fn into_pipe(mut self) -> Result<CdpPipe, String> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd as _;

            self.release_child();
            for fd in [self.commands.as_raw_fd(), self.responses.as_raw_fd()] {
                // SAFETY: `fd` is one of the owned pipe ends above.
                let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
                if flags < 0
                    // SAFETY: `fd` is one of the owned pipe ends above.
                    || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
                {
                    return Err(format!(
                        "the browser DevTools pipe could not be prepared: {}",
                        std::io::Error::last_os_error()
                    ));
                }
            }
            // SAFETY: both descriptors are owned, open, and remain valid for
            // the lifetime of the returned AsyncFd registration.
            let commands =
                unsafe { tokio::io::unix::AsyncFd::register(self.commands) }.map_err(|error| {
                    format!("the browser DevTools pipe could not join the runtime: {error}")
                })?;
            // SAFETY: same ownership guarantee for the response pipe.
            let responses =
                unsafe { tokio::io::unix::AsyncFd::register(self.responses) }.map_err(|error| {
                    format!("the browser DevTools pipe could not join the runtime: {error}")
                })?;
            Ok(CdpPipe {
                commands,
                responses,
                buffer: Vec::new(),
                next_id: 1,
                session_id: None,
            })
        }
        #[cfg(not(unix))]
        {
            Err("the browser DevTools pipe is available on Unix only".to_owned())
        }
    }
}

/// Writes every byte of one command to the non-blocking pipe.
#[cfg(unix)]
async fn write_all_pipe(
    fd: &tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>,
    mut bytes: &[u8],
) -> std::io::Result<()> {
    use std::os::fd::AsRawFd as _;

    while !bytes.is_empty() {
        let mut guard = fd.writable().await?;
        let written = guard.try_io(|inner| {
            // SAFETY: `bytes` is a valid readable slice and the fd is owned.
            let count = unsafe {
                libc::write(
                    inner.get_ref().as_raw_fd(),
                    bytes.as_ptr().cast(),
                    bytes.len(),
                )
            };
            if count < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(count as usize)
            }
        });
        match written {
            Err(_) => {}
            Ok(Ok(0)) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "the browser closed the DevTools pipe",
                ));
            }
            Ok(Ok(count)) => bytes = &bytes[count..],
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Ok(Err(error)) => return Err(error),
        }
    }
    Ok(())
}

/// Reads up to `chunk.len()` bytes from the non-blocking pipe.
#[cfg(unix)]
async fn read_pipe(
    fd: &tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>,
    chunk: &mut [u8],
) -> std::io::Result<usize> {
    use std::os::fd::AsRawFd as _;

    loop {
        let mut guard = fd.readable().await?;
        let read = guard.try_io(|inner| {
            // SAFETY: `chunk` is a valid writable slice and the fd is owned.
            let count = unsafe {
                libc::read(
                    inner.get_ref().as_raw_fd(),
                    chunk.as_mut_ptr().cast(),
                    chunk.len(),
                )
            };
            if count < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(count as usize)
            }
        });
        match read {
            Err(_) => {}
            Ok(Ok(count)) => return Ok(count),
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Ok(Err(error)) => return Err(error),
        }
    }
}

/// One browser-level pipe connection with an optional attached page session.
pub struct CdpPipe {
    #[cfg(unix)]
    commands: tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>,
    #[cfg(unix)]
    responses: tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>,
    #[cfg(not(unix))]
    _unavailable: (),
    /// Bytes read from Chromium that have not yet formed a complete frame.
    ///
    /// Keeping the buffer here (instead of in a future) means a timed-out
    /// command keeps a later response or event intact for the next command,
    /// which ignores ids that do not match its own.
    buffer: Vec<u8>,
    next_id: u64,
    /// The page session flattened onto this browser connection, when attached.
    session_id: Option<String>,
}

impl CdpPipe {
    /// Records the attached page session used by page-level commands.
    pub fn set_session(&mut self, session_id: Option<String>) {
        self.session_id = session_id;
    }

    /// Returns the currently attached page session.
    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Sends one browser-level JSON-RPC command (no `sessionId`).
    ///
    /// # Errors
    ///
    /// Returns the transport error, timeout, or the CDP error object.
    pub async fn call_browser(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        let params = serde_json::to_string(&params)
            .map_err(|error| CdpError::Transport(error.to_string()))?;
        self.call_serialized_inner(method, Zeroizing::new(params), timeout, false)
            .await
    }

    /// Sends one JSON-RPC command on the attached page session.
    ///
    /// Events and responses to earlier commands are ignored without keeping a
    /// copy. The request's serialization buffer is cleared on drop because a
    /// browser command may carry a Vault secret.
    ///
    /// # Errors
    ///
    /// Returns the transport error, timeout, or the CDP error object.
    pub async fn call(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        let params = serde_json::to_string(&params)
            .map_err(|error| CdpError::Transport(error.to_string()))?;
        self.call_serialized(method, Zeroizing::new(params), timeout)
            .await
    }

    /// Sends one session JSON-RPC command whose parameters are already
    /// serialized in a buffer that clears on drop.
    ///
    /// Secret-bearing commands use this path so their plaintext never passes
    /// through an ordinary `serde_json::Value` or `String`.
    ///
    /// # Errors
    ///
    /// Returns the transport error, timeout, or the CDP error object.
    pub async fn call_serialized(
        &mut self,
        method: &str,
        params: Zeroizing<String>,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        self.call_serialized_inner(method, params, timeout, true)
            .await
    }

    async fn call_serialized_inner(
        &mut self,
        method: &str,
        params: Zeroizing<String>,
        timeout: Duration,
        with_session: bool,
    ) -> Result<Value, CdpError> {
        #[cfg(not(unix))]
        {
            let _ = (method, params, timeout, with_session);
            return Err(CdpError::Transport(
                "the browser DevTools pipe is available on Unix only".to_owned(),
            ));
        }
        #[cfg(unix)]
        {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            let method_json = serde_json::to_string(method)
                .map_err(|error| CdpError::Transport(error.to_string()))?;
            let mut serialized = Zeroizing::new(String::with_capacity(params.len() + 128));
            serialized.push_str("{\"id\":");
            write!(&mut *serialized, "{id}").map_err(|_| {
                CdpError::Transport("the browser command could not be built".to_owned())
            })?;
            serialized.push_str(",\"method\":");
            serialized.push_str(&method_json);
            if with_session && let Some(session) = &self.session_id {
                let session_json = Zeroizing::new(
                    serde_json::to_string(session)
                        .map_err(|error| CdpError::Transport(error.to_string()))?,
                );
                serialized.push_str(",\"sessionId\":");
                serialized.push_str(&session_json);
            }
            serialized.push_str(",\"params\":");
            serialized.push_str(&params);
            // The command is NUL-terminated, as Chromium's pipe protocol
            // frames each JSON message.
            serialized.push_str("}\0");
            drop(params);
            if serialized.len() > MAX_CDP_MESSAGE_BYTES {
                return Err(CdpError::Transport(
                    "the browser command is too large".to_owned(),
                ));
            }
            let deadline = tokio::time::Instant::now() + timeout;
            let sent = tokio::time::timeout_at(
                deadline,
                write_all_pipe(&self.commands, serialized.as_bytes()),
            )
            .await;
            drop(serialized);
            match sent {
                // A partial write may have left a broken frame (or half of one)
                // in the pipe. Unlike a response timeout, the connection can no
                // longer be trusted, so poison it and let the daemon restart
                // Chromium.
                Err(_) => return Err(CdpError::SendTimeout),
                Ok(Err(error)) => return Err(CdpError::Transport(short(&error.to_string()))),
                Ok(Ok(())) => {}
            }
            loop {
                if let Some(position) = self.buffer.iter().position(|byte| *byte == 0) {
                    let frame: Vec<u8> = self.buffer.drain(..=position).collect();
                    let Some(response) = std::str::from_utf8(&frame[..position])
                        .ok()
                        .and_then(|text| serde_json::from_str::<Value>(text).ok())
                    else {
                        continue;
                    };
                    if response.get("id").and_then(Value::as_u64) != Some(id) {
                        continue;
                    }
                    if let Some(error) = response.get("error") {
                        let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
                        let message = error
                            .get("message")
                            .and_then(Value::as_str)
                            .map_or_else(|| "unknown error".to_owned(), short);
                        return Err(CdpError::Command { code, message });
                    }
                    return Ok(response.get("result").cloned().unwrap_or(Value::Null));
                }
                if self.buffer.len() > MAX_CDP_MESSAGE_BYTES {
                    return Err(CdpError::Transport(
                        "the browser sent a message that is too large".to_owned(),
                    ));
                }
                let mut chunk = [0u8; 8192];
                match tokio::time::timeout_at(deadline, read_pipe(&self.responses, &mut chunk))
                    .await
                {
                    Err(_) => return Err(CdpError::Timeout),
                    Ok(Ok(0)) => {
                        return Err(CdpError::Transport(
                            "the browser closed the DevTools pipe".to_owned(),
                        ));
                    }
                    Ok(Ok(read)) => self.buffer.extend_from_slice(&chunk[..read]),
                    Ok(Err(error)) => {
                        return Err(CdpError::Transport(short(&error.to_string())));
                    }
                }
            }
        }
    }

    /// Lists the browser's page targets in Chromium's order.
    ///
    /// # Errors
    ///
    /// Returns a readable discovery failure.
    pub async fn page_targets(&mut self, timeout: Duration) -> Result<Vec<PageTarget>, CdpError> {
        let result = self
            .call_browser(
                "Target.getTargets",
                Value::Object(Default::default()),
                timeout,
            )
            .await?;
        let list: RawTargetList = serde_json::from_value(result)
            .map_err(|error| CdpError::Transport(format!("invalid target list: {error}")))?;
        Ok(list
            .targets
            .into_iter()
            .filter(|target| target.kind == "page")
            .map(|target| PageTarget {
                id: target.id,
                title: target.title,
                url: target.url,
            })
            .collect())
    }

    /// Attaches one page target in flattened mode and returns its session ID.
    ///
    /// # Errors
    ///
    /// Returns a readable discovery failure when Chromium refuses the target.
    pub async fn attach_target(
        &mut self,
        target_id: &str,
        timeout: Duration,
    ) -> Result<String, CdpError> {
        let result = self
            .call_browser(
                "Target.attachToTarget",
                serde_json::json!({"targetId": target_id, "flatten": true}),
                timeout,
            )
            .await?;
        result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                CdpError::Transport("the browser did not attach the page target".to_owned())
            })
    }
}

/// Returns a short single-line explanation of a transport error.
fn short(message: &str) -> String {
    let text = message.replace(['\n', '\r'], " ");
    let trimmed = text.trim();
    if trimmed.chars().count() > 180 {
        let mut output: String = trimmed.chars().take(179).collect();
        output.push('…');
        output
    } else {
        trimmed.to_owned()
    }
}
