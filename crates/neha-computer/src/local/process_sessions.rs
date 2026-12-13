//! Managed process and terminal sessions on one Computer.
//!
//! A session outlives the frame that started it: it keeps running while the
//! Space reads its output by cursor, writes its input, or does something else
//! on the same machine. The manager owns every session the channel started, so
//! the end of the channel ends them (Law 7), and each session's output lives in
//! a bounded ring a read can resume from at any time.
//!
//! Process frames do not go through the serial action queue: a wait of up to
//! thirty seconds for output must not hold a `shell` or a file read behind it.
//! The daemon channel spawns one task per process frame beside its reader,
//! exactly as it does for a screen.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::Notify;

use crate::channel::ProcessSignal;

use super::LocalRuntime;
use super::process::{BoxedRead, Identity};

/// How many sessions one Bot may keep on one Computer.
pub const MAX_SESSIONS_PER_BOT: usize = 8;
/// The longest one read may wait for output.
pub const MAX_WAIT: Duration = Duration::from_secs(30);
/// The most text one write may deliver.
pub const MAX_INPUT_BYTES: usize = 16 * 1024;
/// The most output one read returns across both streams.
pub const MAX_READ_BYTES: usize = 16 * 1024;
/// The longest session id the Computer accepts.
pub const MAX_SESSION_ID_BYTES: usize = 128;
/// How many bytes of one stream a session keeps for later reads.
const STREAM_BUFFER_BYTES: usize = 512 * 1024;
/// How long a session's exit waits for its streams to drain.
const DRAIN_GRACE: Duration = Duration::from_secs(2);
/// How long a stop waits for the killed tree to report its exit.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// How long a session waits before it asks again for a kill the platform
/// could not confirm.
const KILL_RETRY: Duration = Duration::from_millis(100);

/// How many consecutive platform errors a polling watch tolerates before it
/// reaps without a group sweep.
#[cfg(target_os = "linux")]
const MAX_WATCH_ERRORS: usize = 50;
/// Why a start was refused: its leader could not be identified.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const UNIDENTIFIED: &str =
    "cannot read the session's process identity, so the session was not started";
/// How often a Darwin session asks whether its leader has ended.
///
/// Darwin has no subreaper and its leader must stay unreaped until the
/// session's process group is ended (see `end_group_before_reap`), so the exit
/// cannot be learned by reaping: it is polled. Twenty milliseconds keeps a
/// waiting read's wake-up close to the exit for the cost of one `proc_pidinfo`
/// call per tick.
#[cfg(target_os = "macos")]
const EXIT_POLL: Duration = Duration::from_millis(20);
/// How often the processes below a Darwin session's leader are sampled.
#[cfg(target_os = "macos")]
const SAMPLE_INTERVAL: Duration = Duration::from_millis(200);

/// The Bot and Run a session belongs to.
///
/// A session is reachable only through the identity that started it: a later
/// Run cannot read, write, or stop an earlier Run's session.
#[derive(Clone, Copy, Debug)]
pub struct Owner<'a> {
    /// The Bot whose folder and access the session uses.
    pub bot: &'a str,
    /// The Run that owns the session.
    pub run: &'a str,
}

/// One session whose process ended, as a channel reports it to the Space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEnded {
    /// The Bot whose session ended.
    pub bot: String,
    /// The Run that owned the session.
    pub run: String,
    /// The session that ended.
    pub session: String,
}

/// What one session start asks the Computer for.
#[derive(Clone, Copy, Debug)]
pub struct StartRequest<'a> {
    /// The Bot whose folder and access the session uses.
    pub bot: &'a str,
    /// The Run that owns the session.
    pub run: &'a str,
    /// The command line to run.
    pub command: &'a str,
    /// Whether the session gets a terminal instead of pipes.
    pub pty: bool,
    /// How long the answer waits for the first output.
    pub wait: Duration,
    /// Environment entries this session's command sees.
    pub env: &'a [(String, String)],
    /// File credentials this session's command reads.
    pub secret_files: &'a [(String, String)],
}

/// The read positions one caller has consumed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursors {
    /// The first stdout byte the caller has not seen.
    pub stdout: u64,
    /// The first stderr byte the caller has not seen.
    pub stderr: u64,
}

/// One stream's increment for one read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    /// The first byte this chunk answers from.
    pub cursor: u64,
    /// The first byte a later read resumes from.
    pub next_cursor: u64,
    /// The bytes themselves, as text.
    pub text: String,
    /// How many bytes between `cursor` and the retained output were lost.
    pub lost_bytes: u64,
    /// Whether this answer reaches the stream's end: its write side is closed
    /// and no byte beyond `next_cursor` is still held for a later read.
    ///
    /// A process that ended can still have pages of unread output, so this is
    /// the only signal a reader may treat as "no more output can arrive". A
    /// withheld tail is only safe to answer once it is true.
    #[serde(default)]
    pub at_end: bool,
}

/// What one session start, read, write, or stop answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessReply {
    /// The session this answer is about.
    pub session: String,
    /// The stdout increment, when this answer has one.
    pub stdout: Chunk,
    /// The stderr increment, when this answer has one.
    pub stderr: Chunk,
    /// Whether the session's process has ended.
    pub exited: bool,
    /// The exit code, when the process exited normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The signal that ended the process, on a platform that reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// Whether the session really runs on a terminal.
    pub pty: bool,
    /// How many bytes a write delivered.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub written: usize,
    /// A platform note the tool result reads, such as a pipe fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One session as a listing describes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessInfo {
    /// The session id.
    pub session: String,
    /// The command line the session runs.
    pub command: String,
    /// Whether the session runs on a terminal.
    pub pty: bool,
    /// Whether the process has ended.
    pub exited: bool,
    /// The first stdout byte an unread session would return.
    pub stdout_cursor: u64,
    /// The first stderr byte an unread session would return.
    pub stderr_cursor: u64,
}

/// What one session listing answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessListReply {
    /// The sessions this Run owns on this Computer.
    pub sessions: Vec<ProcessInfo>,
}

/// One managed process tool call, as the loop parses it.
///
/// A Space turns this into the matching [`HostFrame`](crate::HostFrame); a
/// Computer under the Space's own process serves it directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessCall {
    /// Starts a session.
    Start {
        /// The command line to run.
        command: String,
        /// Whether the session gets a terminal.
        pty: bool,
        /// How long the answer waits for the first output, in milliseconds.
        wait_ms: u64,
    },
    /// Reads a session's output by cursor.
    Read {
        /// The session to read.
        session: String,
        /// The first stdout byte the caller has not seen.
        stdout_cursor: u64,
        /// The first stderr byte the caller has not seen.
        stderr_cursor: u64,
        /// How long the answer may wait for output, in milliseconds.
        wait_ms: u64,
    },
    /// Writes text, or one signal, into a session.
    Write {
        /// The session to write to.
        session: String,
        /// The text to deliver, when this write delivers text.
        input: Option<String>,
        /// The signal to deliver, when this write delivers one.
        signal: Option<ProcessSignal>,
    },
    /// Stops one session.
    Stop {
        /// The session to stop.
        session: String,
    },
    /// Lists this Run's sessions.
    List,
}

/// Which of a session's two streams one piece of state describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stream {
    Stdout,
    Stderr,
}

/// One stream's retained output.
#[derive(Default)]
struct Ring {
    bytes: VecDeque<u8>,
    /// How many bytes this stream produced in total.
    total: u64,
}

impl Ring {
    fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len() as u64;
        self.bytes.extend(bytes.iter().copied());
        while self.bytes.len() > STREAM_BUFFER_BYTES {
            self.bytes.pop_front();
        }
    }

    /// The first byte this ring still holds.
    fn retained_start(&self) -> u64 {
        self.total - self.bytes.len() as u64
    }

    /// Returns the bytes from `cursor`, at most `budget`, plus the position
    /// they start at and the bytes lost before them.
    ///
    /// A cursor past the stream's end cannot name a byte this session produced,
    /// so it is refused instead of underflowing the retained slice.
    fn read(&self, cursor: u64, budget: usize) -> Result<(u64, Vec<u8>, u64), String> {
        if cursor > self.total {
            return Err(format!(
                "the read cursor {cursor} is beyond this stream's {} bytes",
                self.total
            ));
        }
        let retained_start = self.retained_start();
        let lost = retained_start.saturating_sub(cursor);
        let start = cursor.max(retained_start);
        let skip = (start - retained_start) as usize;
        let take = budget.min(self.bytes.len() - skip);
        Ok((
            start,
            self.bytes.iter().skip(skip).take(take).copied().collect(),
            lost,
        ))
    }
}

/// What one session's streams and process state look like right now.
#[derive(Default)]
struct SessionState {
    stdout: Ring,
    stderr: Ring,
    stdout_closed: bool,
    stderr_closed: bool,
    exited: bool,
    exit_code: Option<i32>,
    signal: Option<i32>,
}

/// How one session's input reaches its command.
enum SessionInput {
    /// A pipe session's standard input.
    Pipe(tokio::process::ChildStdin),
    /// A Windows sandbox's standard-input pipe.
    #[cfg(windows)]
    WindowsPipe(tokio::fs::File),
    /// A terminal session's master.
    #[cfg(unix)]
    Terminal(Arc<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>>),
}

/// One live or finished managed session.
struct Session {
    id: String,
    bot: String,
    run: String,
    command: String,
    pty: bool,
    /// The bridged credentials this session's output must not carry.
    ///
    /// The set accumulates every value a staged file ever showed, so a token
    /// that appears in output after a later refresh is still scrubbed.
    redactor: Mutex<super::cli_bridge::Redactor>,
    /// The CLI login copies, held until this record is removed.
    ///
    /// The command ending drops its secret files but not these: a read of the
    /// output still needs the sources to verify a refreshed credential. On
    /// macOS the same guard owns the Seatbelt scratch those sources live in.
    _bridges: super::shell::BridgeHome,
    /// Serializes one session's read and stop protocol.
    ///
    /// Claiming a cursor, taking the output snapshot, and committing the next
    /// cursor must happen as one step; concurrent frames must not interleave.
    read_lock: tokio::sync::Mutex<()>,
    /// Serializes generating an answer and queueing it on the channel.
    ///
    /// The manager commits the next cursor before the daemon queues the reply;
    /// without this lock two in-flight answers could be queued in the opposite
    /// order, leaving the Space on a boundary the daemon has already passed.
    #[cfg(feature = "daemon")]
    answer_lock: Arc<tokio::sync::Mutex<()>>,
    /// The process-group id a pipe session's interrupt signals.
    #[cfg(unix)]
    pid: u32,
    /// The leader's start time, so a reused process id is never signalled.
    #[cfg(target_os = "linux")]
    start_time: Option<u64>,
    /// The leader's birth identity, for the platform with no `/proc`.
    #[cfg(target_os = "macos")]
    birth: Option<(u64, u64)>,
    /// Whether this session may still signal its tree.
    ///
    /// The exit clears it: once the leader is reaped its process id, and the
    /// process group named after it, can belong to an unrelated process. Every
    /// later stop, cancel, or drop then sends no signal at all.
    kill_armed: AtomicBool,
    /// When the oldest unanswered kill first asked.
    ///
    /// An identity the platform cannot read for longer than the stop grace is
    /// force-stopped by the pid the owner still holds, so a supervisor always
    /// ends and a shutdown can wait for it.
    #[cfg(unix)]
    kill_asked: Mutex<Option<tokio::time::Instant>>,
    /// Whether the owner gave up naming the leader and killed it directly.
    ///
    /// The wait then stops asking for the identity: the leader was signalled
    /// while it was still this session's, and `wait` is what ends it.
    #[cfg(unix)]
    forced: AtomicBool,
    /// When the owner last signalled the leader itself.
    ///
    /// A wait that cannot read the identity after this still knows the leader
    /// was signalled while it was this session's, so the plain `wait` ends it.
    #[cfg(unix)]
    kill_sent: Mutex<Option<tokio::time::Instant>>,
    /// Whether the group sweep was skipped because the exit was not confirmed.
    sweep_skipped: AtomicBool,
    /// Whether a kill is waiting for an identity the platform could not read.
    ///
    /// The task that holds the leader retries the kill until the platform
    /// answers or the leader ends, so no request to end the tree is lost.
    #[cfg(unix)]
    kill_pending: AtomicBool,
    /// Wakes the task that holds the leader when a kill is pending.
    #[cfg(unix)]
    retry_kill: Notify,
    /// A signal the owner has not delivered yet, with its answer.
    ///
    /// Only the task that owns the `Child` signals it, so an interrupt waits
    /// here for that task and is told whether the signal actually left.
    #[cfg(unix)]
    signal_pending: Mutex<Option<SignalRequest>>,
    /// Where this session's natural exit is reported, when the Computer has a
    /// channel to the Space.
    ended: Option<tokio::sync::mpsc::UnboundedSender<SessionEnded>>,
    state: Mutex<SessionState>,
    notify: Notify,
    input: tokio::sync::Mutex<Option<SessionInput>>,
    /// The cursors the last answer left the caller at, for eviction.
    last_read: Mutex<Cursors>,
    /// The cursor the last request asked from, so a lost answer can be retried.
    last_request: Mutex<Cursors>,
    /// The private files and fences this session's command needs while it
    /// runs. Their `Drop` removes them when the session ends.
    _guards: Mutex<Option<super::shell::SessionGuards>>,
    #[cfg(windows)]
    job: Mutex<Option<crate::win32::JobObject>>,
    /// The processes observed below the session's leader on a platform
    /// without a subreaper. The exit kills whatever the group signal missed.
    #[cfg(target_os = "macos")]
    tree: Mutex<Option<super::darwin_process::Tree>>,
    _pumps: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// How many pumps the readers started, recorded once they exist.
    ///
    /// `usize::MAX` means the readers have not registered yet: the supervisor
    /// starts with the session, so it must wait for this count rather than
    /// read an initial zero and close the streams on a fast exit.
    pumps_expected: AtomicUsize,
    pumps_done: AtomicUsize,
}

impl Session {
    fn owns(&self, owner: Owner<'_>) -> bool {
        self.bot == owner.bot && self.run == owner.run
    }

    /// Records one pump's bytes, unless the session already ended.
    ///
    /// The exit waits for its pumps, but a pump that outlives the drain grace
    /// would otherwise append output after the answer said the process ended.
    /// A stream that already closed accepts nothing either.
    fn push(&self, stream: Stream, bytes: &[u8]) {
        {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let closed = match stream {
                Stream::Stdout => state.stdout_closed,
                Stream::Stderr => state.stderr_closed,
            };
            if state.exited || closed {
                return;
            }
            match stream {
                Stream::Stdout => state.stdout.push(bytes),
                Stream::Stderr => state.stderr.push(bytes),
            }
        }
        self.notify.notify_waiters();
    }

    fn close_stream(&self, stream: Stream) {
        {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            match stream {
                Stream::Stdout => state.stdout_closed = true,
                Stream::Stderr => state.stderr_closed = true,
            }
        }
        self.notify.notify_waiters();
    }

    fn has_output(&self, cursors: Cursors) -> bool {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.stdout.total > cursors.stdout || state.stderr.total > cursors.stderr
    }

    fn exited(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .exited
    }

    /// Records how far one answer moved the caller.
    fn remember_read(&self, cursors: Cursors) {
        if let Ok(mut last) = self.last_read.lock() {
            *last = cursors;
        }
    }

    /// Whether every byte this session produced has been answered.
    fn fully_read(&self) -> bool {
        let Ok(last) = self.last_read.lock() else {
            return false;
        };
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        last.stdout >= state.stdout.total && last.stderr >= state.stderr.total
    }

    /// Accepts only a cursor this session can answer without skipping bytes.
    ///
    /// The daemon decides where a credential starts in the retained stream. A
    /// cursor inside one would begin after the match, so the rest of the token
    /// would be answered as if it were plain output. The safe cursors are the
    /// boundary this session left the caller at, and a retry of the boundary
    /// the previous request asked from when its answer was lost.
    fn claim_read(&self, cursors: Cursors) -> Result<(), String> {
        let last_read = *self
            .last_read
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let last_request = *self
            .last_request
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if cursors != last_read && cursors != last_request {
            return Err(format!(
                "the read cursor is not a byte this session answered; read stdout from {} and stderr from {}",
                last_read.stdout, last_read.stderr
            ));
        }
        let mut request = self
            .last_request
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *request = cursors;
        Ok(())
    }

    /// Re-reads the staged logins and accumulates every credential they carry.
    ///
    /// The read runs off the async worker and outside the ring's state lock.
    /// Any expected source that cannot be read safely fails the answer closed:
    /// a token the daemon cannot see must not be answered as plain output.
    async fn refresh_redactor(&self) -> Result<super::cli_bridge::Redactor, String> {
        let sources = self._bridges.redaction_sources().to_vec();
        let refreshed = if sources.is_empty() {
            Vec::new()
        } else {
            tokio::task::spawn_blocking(move || super::cli_bridge::refreshed_values(&sources))
                .await
                .map_err(|_| "the staged CLI login check failed".to_owned())??
        };
        let mut redactor = self
            .redactor
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !refreshed.is_empty() {
            let mut values = redactor.values().to_vec();
            values.extend(refreshed);
            *redactor = super::cli_bridge::Redactor::new(values);
        }
        Ok(redactor.clone())
    }

    /// Builds one answer from the retained output and the process state.
    fn reply(
        &self,
        cursors: Cursors,
        redactor: &super::cli_bridge::Redactor,
    ) -> Result<ProcessReply, String> {
        self.claim_read(cursors)?;
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let mut budget = MAX_READ_BYTES;
        let stdout = chunk(
            &state.stdout,
            cursors.stdout,
            budget,
            state.stdout_closed,
            redactor,
        )?;
        budget = budget.saturating_sub(stdout.text.len());
        let stderr = chunk(
            &state.stderr,
            cursors.stderr,
            budget,
            state.stderr_closed,
            redactor,
        )?;
        Ok(ProcessReply {
            session: self.id.clone(),
            stdout,
            stderr,
            exited: state.exited,
            exit_code: state.exit_code,
            signal: state.signal,
            pty: self.pty,
            written: 0,
            note: None,
        })
    }

    /// Writes text into the session's input.
    async fn write_text(&self, text: &str) -> Result<usize, String> {
        let mut guard = self.input.lock().await;
        let Some(input) = guard.as_mut() else {
            return Err("the session no longer accepts input".to_owned());
        };
        let result = match input {
            SessionInput::Pipe(stdin) => {
                stdin.write_all(text.as_bytes()).await.map(|()| text.len())
            }
            #[cfg(windows)]
            SessionInput::WindowsPipe(file) => {
                file.write_all(text.as_bytes()).await.map(|()| text.len())
            }
            #[cfg(unix)]
            SessionInput::Terminal(terminal) => write_terminal(terminal, text.as_bytes()).await,
        };
        match result {
            Ok(written) => {
                // A line-oriented CLI sees its input when the line ends.
                if text.ends_with('\n')
                    && let SessionInput::Pipe(stdin) = input
                {
                    let _ = stdin.flush().await;
                }
                Ok(written)
            }
            Err(error) => Err(format!("cannot write to the session: {error}")),
        }
    }

    /// What this session knows about its leader right now.
    ///
    /// Every signal path asks this first. A recorded exit clears the arming
    /// flag, and the platform's identity check covers the window between the
    /// leader being reaped and the exit task running: a process id, and the
    /// process group named after it, can already belong to someone else. A
    /// platform that cannot answer says so instead of guessing: the caller
    /// then sends no signal and keeps the session armed.
    fn leader(&self) -> Identity<()> {
        use super::process::Identity;
        if !self.kill_armed.load(Ordering::SeqCst) || self.exited() {
            return Identity::Gone;
        }
        #[cfg(target_os = "linux")]
        {
            // A start refuses an unreadable identity, so this is always the
            // time read at the spawn; a missing one is still never a licence.
            let Some(recorded) = self.start_time else {
                return Identity::Unknown;
            };
            match super::process::process_identity(self.pid) {
                Identity::Live(now) if now == recorded => Identity::Live(()),
                // The id names another process now.
                Identity::Live(_) => Identity::Gone,
                Identity::Gone => Identity::Gone,
                Identity::Unknown => Identity::Unknown,
            }
        }
        #[cfg(target_os = "macos")]
        {
            let Some(birth) = self.birth else {
                return Identity::Unknown;
            };
            super::darwin_process::presence(self.pid, birth)
        }
        #[cfg(windows)]
        {
            // A Windows session signals through its Job handle, which names the
            // tree itself; the exit path closes it.
            Identity::Live(())
        }
    }

    /// Refuses a signal once the session's leader is gone, or cannot be
    /// confirmed.
    fn require_live(&self) -> Result<(), String> {
        match self.leader() {
            Identity::Live(()) => Ok(()),
            Identity::Gone => Err("this session has ended, so no signal was sent".to_owned()),
            Identity::Unknown => Err(
                "this Computer cannot read the session's process right now, so no signal was sent; try again"
                    .to_owned(),
            ),
        }
    }

    /// Delivers one signal to the session.
    async fn signal(&self, signal: ProcessSignal) -> Result<(), String> {
        match signal {
            ProcessSignal::Interrupt => self.interrupt().await,
            ProcessSignal::Eof => {
                if self.pty {
                    return self.write_text("\u{4}").await.map(|_| ());
                }
                // Closing the writer is end-of-file for a pipe session.
                let mut guard = self.input.lock().await;
                let _ = guard.take();
                Ok(())
            }
        }
    }

    /// Sends one interrupt through the session's one signal entry.
    ///
    /// A terminal receives it through its line discipline, as a person's
    /// Ctrl-C would; a pipe session's process group receives `SIGINT`; a
    /// Windows pipe session has no console, so its whole tree ends. Every path
    /// checks the leader's identity first and refuses an ended session.
    async fn interrupt(&self) -> Result<(), String> {
        self.require_live()?;
        if self.pty {
            return self.write_text("\u{3}").await.map(|_| ());
        }
        #[cfg(unix)]
        {
            // The owner of the `Child` sends every signal that names the leader
            // or its group: it holds the leader unreaped, so the group it names
            // cannot belong to a reused process id. This path waits for that
            // answer, so success means the signal left.
            let (answer, confirmation) = tokio::sync::oneshot::channel();
            let state = Arc::new(std::sync::atomic::AtomicU8::new(SIGNAL_PENDING));
            let _cancel = CancelOnDrop(Arc::clone(&state));
            *self
                .signal_pending
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(SignalRequest {
                signal: libc::SIGINT,
                deadline: tokio::time::Instant::now() + STOP_GRACE,
                state,
                answer,
            });
            self.retry_kill.notify_one();
            match tokio::time::timeout(STOP_GRACE, confirmation).await {
                Ok(Ok(result)) => result,
                // The owner is gone or never answered: the caller must not be
                // told a signal it cannot vouch for.
                _ => Err("the session did not confirm the interrupt".to_owned()),
            }
        }
        #[cfg(windows)]
        {
            // A Windows pipe session has no console to signal; ending its tree
            // is the only reliable interrupt. The tool result says what
            // happened.
            self.kill();
            Ok(())
        }
    }

    /// Asks for the session's whole process tree to end.
    ///
    /// Every signal that names the leader or its process group comes from the
    /// task that owns the `Child`: that task cannot reap while it signals, so
    /// the ids it names are still the session's. This path only sets the flag
    /// and wakes that task; it never sends a frame itself. A session whose exit
    /// was recorded, or was refused, has released its permission to signal.
    fn kill(&self) {
        #[cfg(unix)]
        {
            if !self.kill_armed.load(Ordering::SeqCst) {
                return;
            }
            if let Identity::Gone = self.leader() {
                self.settle_kill();
                self.disarm();
                return;
            }
            self.kill_pending.store(true, Ordering::SeqCst);
            self.retry_kill.notify_one();
        }
        #[cfg(windows)]
        if let Ok(job) = self.job.lock()
            && let Some(job) = job.as_ref()
        {
            // A Job is a handle, not a process id: closing it cannot name a
            // reused process, so this path may signal from anywhere.
            job.terminate();
        }
    }

    /// Delivers the requests another task left for the owner.
    ///
    /// The owner of the `Child` runs this whenever it wakes: it delivers a
    /// queued interrupt and signals the tree for a pending kill. Only it may
    /// name the leader or its process group.
    #[cfg(unix)]
    fn service_requests(&self) {
        let signal = self
            .signal_pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        let mut skipped = None;
        if let Some(request) = signal {
            // Cancelled while it waited: the caller was told the request failed,
            // so nothing is delivered now or later.
            if request.state.load(Ordering::SeqCst) == SIGNAL_CANCELLED
                || request.answer.is_closed()
            {
                skipped = Some(request);
            } else if tokio::time::Instant::now() >= request.deadline {
                let _ = request
                    .answer
                    .send(Err("the interrupt was not delivered in time".to_owned()));
            } else {
                match self.leader() {
                    Identity::Live(()) => {
                        // Claim it after the identity check: a caller that stops
                        // waiting from here on loses the race and is told the
                        // signal was committed.
                        if request
                            .state
                            .compare_exchange(
                                SIGNAL_PENDING,
                                SIGNAL_CLAIMED,
                                Ordering::SeqCst,
                                Ordering::SeqCst,
                            )
                            .is_ok()
                            && tokio::time::Instant::now() < request.deadline
                        {
                            let outcome = super::process::signal_group(self.pid, request.signal)
                                .map_err(|error| error.to_string());
                            let _ = request.answer.send(outcome);
                        } else {
                            let _ = request
                                .answer
                                .send(Err("the interrupt was not delivered in time".to_owned()));
                        }
                    }
                    // The platform could not name the leader just now: the request
                    // goes back with its answer, so the caller hears the truth.
                    Identity::Unknown => {
                        *self
                            .signal_pending
                            .lock()
                            .unwrap_or_else(|error| error.into_inner()) = Some(request);
                    }
                    Identity::Gone => {
                        let _ = request
                            .answer
                            .send(Err("the session's leader has already ended".to_owned()));
                    }
                }
            }
        }
        drop(skipped);
        if self.kill_pending.load(Ordering::SeqCst) {
            self.signal_owned();
            // A platform that will not name the leader cannot be waited on
            // forever: past the stop grace the owner still holds the unreaped
            // child, so the pid it was spawned with is still this session's.
            let overdue = {
                let mut asked = self
                    .kill_asked
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let first = *asked.get_or_insert_with(tokio::time::Instant::now);
                tokio::time::Instant::now() >= first + STOP_GRACE
            };
            if overdue && self.kill_pending.load(Ordering::SeqCst) {
                // The platform would not name the leader, so the snapshot of
                // its descendants could not be trusted either: the tree is
                // ended as far as the group reaches and reported unconfirmed.
                self.sweep_skipped.store(true, Ordering::SeqCst);
                super::process::kill_descendants(Some(self.pid));
                super::process::kill_group(Some(self.pid));
                self.forced.store(true, Ordering::SeqCst);
                self.settle_kill();
                self.kill_asked
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take();
            }
        }
    }

    /// Signals the tree while the caller owns the `Child`.
    ///
    /// Only the supervising task calls this. It holds the leader unreaped, so
    /// both the leader's id and the descendants it recorded are still this
    /// session's, whatever another task is doing.
    #[cfg(unix)]
    fn signal_owned(&self) {
        if !self.kill_armed.load(Ordering::SeqCst) || self.exited() {
            return;
        }
        match self.leader() {
            Identity::Live(()) => {
                super::process::kill_descendants(Some(self.pid));
                *self
                    .kill_sent
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(tokio::time::Instant::now());
                self.settle_kill();
            }
            Identity::Gone => {
                self.settle_kill();
                self.disarm();
            }
            // The platform could not name the leader just now; the flag stays
            // set and the supervising task asks again after its retry delay.
            Identity::Unknown => {}
        }
    }

    /// Whether any request is still waiting for the platform.
    #[cfg(unix)]
    fn has_pending(&self) -> bool {
        self.kill_pending.load(Ordering::SeqCst)
            || self
                .signal_pending
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .is_some()
    }

    /// Clears a pending kill: the platform answered.
    #[cfg(unix)]
    fn settle_kill(&self) {
        self.kill_pending.store(false, Ordering::SeqCst);
    }

    /// Releases this session's permission to signal its tree.
    fn disarm(&self) {
        self.kill_armed.store(false, Ordering::SeqCst);
    }

    /// Whether this session may still signal its tree, for the exit tests.
    #[cfg(test)]
    fn is_armed(&self) -> bool {
        self.kill_armed.load(Ordering::SeqCst)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Writes one pipe's output into a session.
async fn pump(mut reader: BoxedRead, session: Arc<Session>, stream: Stream) {
    let mut buffer = vec![0u8; 8192];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) => break,
            Ok(count) => session.push(stream, &buffer[..count]),
            Err(_) => break,
        }
    }
    session.close_stream(stream);
    session.pumps_done.fetch_add(1, Ordering::SeqCst);
    session.notify.notify_waiters();
}

/// Reads one terminal master until the terminal ends.
#[cfg(unix)]
async fn pump_terminal(
    terminal: Arc<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>>,
    session: Arc<Session>,
) {
    use std::os::fd::AsRawFd as _;

    let mut buffer = [0u8; 8192];
    loop {
        let Ok(mut ready) = terminal.readable().await else {
            break;
        };
        let outcome = ready.try_io(|inner| {
            // SAFETY: the buffer is writable and the descriptor is a live
            // terminal master owned by this session.
            let read = unsafe {
                libc::read(
                    inner.get_ref().as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                )
            };
            if read < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(read as usize)
            }
        });
        match outcome {
            // Every slave closed: Linux reports it as an error, not end-of-file.
            Ok(Ok(0)) | Ok(Err(_)) => break,
            Ok(Ok(count)) => session.push(Stream::Stdout, &buffer[..count]),
            // Readiness was consumed by another wait; the terminal has nothing
            // to read right now.
            Err(_would_block) => continue,
        }
    }
    session.close_stream(Stream::Stdout);
    session.pumps_done.fetch_add(1, Ordering::SeqCst);
    session.notify.notify_waiters();
}

/// Writes bytes to one terminal master, waiting for the terminal to accept them.
#[cfg(unix)]
async fn write_terminal(
    terminal: &tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>,
    bytes: &[u8],
) -> std::io::Result<usize> {
    use std::os::fd::AsRawFd as _;

    let mut written = 0;
    while written < bytes.len() {
        let mut ready = terminal.writable().await?;
        let outcome = ready.try_io(|inner| {
            // SAFETY: the remaining slice is readable and the descriptor is a
            // live terminal master owned by this session.
            let count = unsafe {
                libc::write(
                    inner.get_ref().as_raw_fd(),
                    bytes[written..].as_ptr().cast(),
                    bytes.len() - written,
                )
            };
            if count < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(count as usize)
            }
        });
        match outcome {
            Ok(Ok(0)) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(Ok(count)) => written += count,
            Ok(Err(error)) => return Err(error),
            Err(_would_block) => {}
        }
    }
    Ok(written)
}

/// Waits for one session's command to end, then records its exit.
async fn finish(
    session: Arc<Session>,
    wait: super::shell::SessionWait,
    unconfirmed: Arc<std::sync::atomic::AtomicUsize>,
) {
    // Darwin has no subreaper: the tree is sampled while the session lives and
    // its process group is ended when its leader ends. On Linux the wrapper
    // around the session's leader owns that job, and a namespace ends with its
    // last process.
    #[cfg(target_os = "macos")]
    let mut tree = session
        .tree
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    let status = match wait {
        #[allow(unused_mut)]
        super::shell::SessionWait::Child(mut child) => {
            #[cfg(target_os = "macos")]
            {
                end_group_before_reap(&session, child, tree.as_mut()).await
            }
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                end_group_before_reap(&session, child).await
            }
            #[cfg(windows)]
            {
                child.wait().await
            }
        }
        #[cfg(windows)]
        super::shell::SessionWait::Boxed(wait) => wait.await,
    };
    // A Windows session's Job owns the tree, and the wait above observes only
    // the leader: close the Job now so kill-on-close ends every descendant
    // before its output descriptors can keep the pumps (and this session)
    // alive. The Unix paths end their tree in `kill` or in the subreaper.
    #[cfg(windows)]
    {
        let job = session
            .job
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(job) = job {
            job.close();
        }
    }
    // The leader is reaped now, so its id can be reused from this point on.
    // The session releases its permission to signal before anything else
    // looks at an exit that a stop or a drop might race with, and the private
    // files and platform lease it held while it ran end with its command.
    if session.sweep_skipped.load(Ordering::SeqCst) {
        unconfirmed.fetch_add(1, Ordering::SeqCst);
    }
    session.disarm();
    drop(
        session
            ._guards
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take(),
    );
    // The command's exit does not always end its output: a descendant may keep
    // a pipe or the terminal open for a moment. A short grace lets the readers
    // deliver what the command wrote before the answer says it ended.
    let deadline = tokio::time::Instant::now() + DRAIN_GRACE;
    // The readers register after this task starts, so the count may still be
    // the "not yet recorded" sentinel; a fast exit must wait for it rather than
    // read an initial zero and close the streams on output nobody has read.
    let pumps = loop {
        let expected = session.pumps_expected.load(Ordering::SeqCst);
        if expected != usize::MAX {
            break expected;
        }
        if tokio::time::Instant::now() >= deadline {
            break 0;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    };
    while session.pumps_done.load(Ordering::SeqCst) < pumps {
        let notified = session.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if session.pumps_done.load(Ordering::SeqCst) >= pumps {
            break;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let _ = tokio::time::timeout(remaining, notified).await;
    }
    {
        let mut state = session
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.exited = true;
        // A pump that missed the drain grace is still reading a descriptor a
        // descendant keeps open. No more of its output may join the session
        // after this point, and a reader that reaches the retained end must
        // see the stream as ended.
        state.stdout_closed = true;
        state.stderr_closed = true;
        if let Ok(status) = status {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt as _;
                state.signal = status.signal();
            }
            state.exit_code = status.code();
        }
    }
    session.notify.notify_waiters();
    if let Some(ended) = &session.ended {
        let _ = ended.send(SessionEnded {
            bot: session.bot.clone(),
            run: session.run.clone(),
            session: session.id.clone(),
        });
    }
}

/// Waits for a session's leader to end, retrying a kill the platform could
/// not confirm.
///
/// This task holds the leader's child handle, so it is the one that can keep
/// asking. Every retry reads the identity again: the kill is neither lost nor
/// sent to a process this Computer cannot vouch for, and it stops as soon as

/// Ends a Darwin session's process group once its leader has ended, before
/// the leader is reaped.
///
/// Darwin has no subreaper: a background child that outlives its leader is
/// reparented to launchd, and one born and orphaned between two samples is
/// never seen by the tree. It stays in the leader's process group, though. So
/// the leader is watched without being waited for, and the group is ended
/// while the leader is still in the process table: its process id is
/// reserved for as long, so the group it names cannot be anyone else's. The
/// observed tree is ended as well, for a descendant that moved to a group of
/// its own.
#[cfg(target_os = "macos")]
async fn end_group_before_reap(
    session: &Arc<Session>,
    mut child: tokio::process::Child,
    mut tree: Option<&mut super::darwin_process::Tree>,
) -> std::io::Result<std::process::ExitStatus> {
    let Some(pid) = child.id() else {
        return child.wait().await;
    };
    let mut tick = tokio::time::interval(EXIT_POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // An interval's first tick completes at once; the loop's own check runs
    // now instead.
    tick.tick().await;
    let mut since_sample = Duration::ZERO;
    let mut retry_at: Option<tokio::time::Instant> = None;
    while !super::darwin_process::exited_unreaped(pid) {
        // A leader whose identity the platform would not name was already
        // signalled while it was still this session's; the plain wait below
        // is what ends it, so an unreadable identity cannot hold this forever.
        if session.forced.load(Ordering::SeqCst) {
            break;
        }
        // The owner signalled the leader itself: if the platform still cannot
        // name its exit after the stop grace, the plain wait below is what
        // ends it, so this cannot hold the supervisor forever.
        let signalled = *session
            .kill_sent
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if signalled.is_some_and(|sent| tokio::time::Instant::now() >= sent + STOP_GRACE) {
            break;
        }
        let retry = async {
            match retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _ = tick.tick() => {
                since_sample += EXIT_POLL;
                if since_sample >= SAMPLE_INTERVAL {
                    since_sample = Duration::ZERO;
                    if let Some(tree) = tree.as_deref_mut() {
                        tree.sample();
                    }
                }
            }
            // A stop, a Run's end, or a drop asked for the tree; the owner of
            // the `Child` is the task that signals it.
            _ = session.retry_kill.notified() => session.service_requests(),
            _ = retry => {
                session.service_requests();
                retry_at = None;
            }
        }
        // A kill that waits for an unreadable identity is asked again until
        // the platform answers.
        if session.has_pending() && retry_at.is_none() {
            retry_at = Some(tokio::time::Instant::now() + KILL_RETRY);
        }
    }
    // SAFETY: the leader is a zombie until `wait` below reaps it, so its
    // process id is reserved and the negative id names this session's own
    // process group and nothing else. SIGKILL needs no handler.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    if let Some(tree) = tree {
        tree.finish();
    }
    child.wait().await
}

/// Ends a Linux session's process group once its leader has ended, before the
/// leader is reaped.
///
/// A SIGKILLed leader runs no exit trap, and a child it forked at that instant
/// joined the process group after the kill's own signal went out. The group is
/// swept once more, but only while the leader is still in the process table:
/// `waitid` reports the exit without reaping, so the process id stays reserved
/// and the group it names cannot be another process's. The returned future
/// leaves the reap to its caller.
#[cfg(target_os = "linux")]
async fn end_group_before_reap(
    session: &Arc<Session>,
    mut child: tokio::process::Child,
) -> std::io::Result<std::process::ExitStatus> {
    let Some(pid) = child.id() else {
        return child.wait().await;
    };
    // The kernel's pollable handle reports the exit without reaping the
    // leader, so the group sweep still sees the id reserved, and no blocking
    // thread is held for the whole life of a session. A kernel that cannot
    // provide one, or a watch that fails, falls back to reporting the exit on
    // a blocking thread: the session is never left without a supervisor.
    let registered = pidfd(pid).and_then(|fd| {
        // SAFETY: the `AsyncFd` takes ownership of the descriptor and keeps it
        // open for its whole life, so it names this process.
        unsafe { tokio::io::unix::AsyncFd::register(fd) }.ok()
    });
    let observed = match registered {
        Some(fd) => match watch_pidfd(pid, fd, session).await {
            Ok(()) => Ok(()),
            Err(_) => watch_without_pidfd(pid, session).await,
        },
        None => watch_without_pidfd(pid, session).await,
    };
    // An exit the platform could not report proves nothing about the leader, so
    // the group is left alone and the reap still happens. The owner keeps
    // answering stop requests while it waits: a report that failed says nothing
    // about the leader, and the tree must still be reachable.
    if observed.is_ok() {
        // The leader is a zombie: its id is reserved, so the group is this
        // session's and nothing else's.
        super::process::kill_group(Some(pid));
        return child.wait().await;
    }
    // The tree was never swept: the shutdown must not report it as confirmed.
    session.sweep_skipped.store(true, Ordering::SeqCst);
    let mut reap = Box::pin(child.wait());
    loop {
        tokio::select! {
            biased;
            status = &mut reap => return status,
            _ = session.retry_kill.notified() => session.service_requests(),
            _ = tokio::time::sleep(KILL_RETRY) => session.service_requests(),
        }
    }
}

/// Waits for one leader's exit through the kernel's pollable handle.
#[cfg(target_os = "linux")]
async fn watch_pidfd(
    pid: u32,
    fd: tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>,
    session: &Arc<Session>,
) -> std::io::Result<()> {
    let mut retry_at: Option<tokio::time::Instant> = None;
    loop {
        let retry = async {
            match retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            biased;
            ready = fd.readable() => {
                // Readiness says the leader ended; `waitid` confirms it while
                // leaving the zombie in place for the group sweep.
                let _ready = ready?;
                return match waitid_nowait(pid) {
                    Ok(true) => Ok(()),
                    Ok(false) | Err(_) => Err(std::io::Error::other(
                        "the readiness did not name a finished leader",
                    )),
                };
            }
            // A stop, a Run's end, a drop, or an interrupt asked for the tree;
            // the owner of the `Child` is the task that signals it.
            _ = session.retry_kill.notified() => session.service_requests(),
            _ = retry => {
                session.service_requests();
                retry_at = None;
            }
        }
        if session.has_pending() && retry_at.is_none() {
            retry_at = Some(tokio::time::Instant::now() + KILL_RETRY);
        }
    }
}

/// Reports one leader's exit without reaping it.
///
/// `Ok(true)` means the leader ended and stays a zombie; `Ok(false)` means it
/// is still running; an error means the platform could not answer.
#[cfg(target_os = "linux")]
fn waitid_nowait(pid: u32) -> std::io::Result<bool> {
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: the leader is unreaped and owned by this task, so its pid
        // names it; the buffer is a live local and WNOWAIT leaves the zombie.
        let outcome = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as _,
                &raw mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if outcome == 0 {
            // WNOHANG returns at once whether or not the leader ended, so the
            // report itself decides: an empty one means it is still running.
            // SAFETY: `waitid` filled the structure it was given.
            return Ok(unsafe { info.si_pid() } != 0);
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EINTR) {
            return Err(error);
        }
    }
}

#[cfg(target_os = "linux")]
fn pidfd(pid: u32) -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd as _;
    // SAFETY: `pidfd_open` returns a new descriptor the caller owns; a negative
    // return is checked before it is wrapped.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::c_long, 0) } as i32;
    (fd >= 0).then(|| unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
}

/// Polls for one leader's exit, without reaping it and without a blocking
/// thread.
///
/// A kernel without `pidfd_open` has no readiness to wait on, so the exit is
/// polled at the kill retry cadence. The owner still services stop requests
/// between polls, and the group is swept while the leader is a zombie, before
/// the caller reaps it.
#[cfg(target_os = "linux")]
async fn watch_without_pidfd(pid: u32, session: &Arc<Session>) -> std::io::Result<()> {
    let mut retry_at: Option<tokio::time::Instant> = None;
    let mut errors = 0usize;
    loop {
        match waitid_nowait(pid) {
            Ok(true) => return Ok(()),
            // The leader was already reaped, so its id proves nothing about the
            // group: the caller must not sweep it.
            Err(error) if error.raw_os_error() == Some(libc::ECHILD) => return Err(error),
            Ok(false) => errors = 0,
            Err(_) => {
                // A platform that keeps failing cannot be polled forever: the
                // caller reaps without a sweep rather than looping here.
                errors += 1;
                if errors >= MAX_WATCH_ERRORS {
                    return Err(std::io::Error::other(
                        "the platform could not report the leader's exit",
                    ));
                }
            }
        }
        let retry = async {
            match retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            biased;
            _ = session.retry_kill.notified() => session.service_requests(),
            _ = retry => {
                session.service_requests();
                retry_at = None;
            }
            _ = tokio::time::sleep(KILL_RETRY) => {}
        }
        if session.has_pending() && retry_at.is_none() {
            retry_at = Some(tokio::time::Instant::now() + KILL_RETRY);
        }
    }
}

/// One interrupt waiting for the task that owns a session's `Child`.
///
/// The deadline is the caller's: a request it has stopped waiting for must not
/// be delivered later, so the owner drops an expired one instead of signalling
/// a session nobody is listening to.
#[cfg(unix)]
struct SignalRequest {
    signal: i32,
    deadline: tokio::time::Instant,
    /// Who decides: `PENDING` until the caller cancels or the owner claims it.
    ///
    /// A caller that stops waiting and an owner that is about to signal race on
    /// this one value; neither can act after the other wins.
    state: Arc<std::sync::atomic::AtomicU8>,
    answer: tokio::sync::oneshot::Sender<Result<(), String>>,
}

/// The request states: waiting, claimed by the owner, or cancelled.
#[cfg(unix)]
const SIGNAL_PENDING: u8 = 0;
#[cfg(unix)]
const SIGNAL_CLAIMED: u8 = 1;
#[cfg(unix)]
const SIGNAL_CANCELLED: u8 = 2;

/// Cancels its request when the caller stops waiting.
#[cfg(unix)]
struct CancelOnDrop(Arc<std::sync::atomic::AtomicU8>);

#[cfg(unix)]
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let _ = self.0.compare_exchange(
            SIGNAL_PENDING,
            SIGNAL_CANCELLED,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }
}

/// One start that has not been answered yet.
///
/// The record exists before the command is spawned, so the Run's end, a
/// cancellation, or the channel's end can stop a start that is still waiting
/// for its first output. It stays until the start's answer is queued, so a
/// Cancel still reaches a start that has already committed. `cancelled` is the
/// start task's flag; `session` is the process once it exists, so a
/// cancellation that lands after the spawn can still kill the tree the Space
/// has no id for.
struct Starting {
    bot: String,
    run: String,
    /// The request that asked for this start, so its Cancel reaches it.
    request: Option<u64>,
    cancelled: Arc<AtomicBool>,
    session: Arc<Mutex<Option<Arc<Session>>>>,
    /// Set by the commit: the session is registered and only its answer is
    /// still owed.
    committed: bool,
}

impl Starting {
    fn owns(&self, owner: Owner<'_>) -> bool {
        self.bot == owner.bot && self.run == owner.run
    }
}

/// One Bot's and Run's sessions plus the starts in flight.
#[derive(Default)]
struct Registry {
    sessions: HashMap<String, Arc<Session>>,
    /// Starts that have not answered yet, by session id.
    starting: HashMap<String, Starting>,
}

impl Registry {
    fn sessions_for_bot(&self, bot: &str) -> usize {
        self.sessions
            .values()
            .filter(|session| session.bot == bot)
            .count()
            + self
                .starting
                .values()
                .filter(|starting| starting.bot == bot && !starting.committed)
                .count()
    }
}

/// The sessions one Computer channel started.
pub struct ProcessManager {
    /// How many trees could not be confirmed ended, counted by the task that
    /// would have confirmed them.
    unconfirmed: Arc<std::sync::atomic::AtomicUsize>,
    /// Every supervising task, whether or not its session is still registered.
    ///
    /// A cancelled or rolled-back start removes its record before the tree is
    /// reaped, so the shutdown waits on this list rather than the session map.
    supervisors: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// The registry is shared with the tickets, so a ticket can be moved into
    /// the task that serves its start and still roll it back when dropped.
    registry: Arc<Mutex<Registry>>,
    ids: AtomicU64,
    /// What every session id this manager makes starts with.
    ///
    /// A session id reaches the Space, which keys its sessions by it. Two
    /// managers must never produce the same id: a new channel on the same
    /// Computer, or two Computers in one Space process, would otherwise
    /// overwrite the other's record and its withheld window.
    scope: String,
    /// Where one session's natural exit is reported, when the Computer has a
    /// channel to the Space. A Computer the Space runs in its own process has
    /// none: its exit is recorded where the Space reads it.
    ended: Option<tokio::sync::mpsc::UnboundedSender<SessionEnded>>,
    /// Set by [`shutdown`](Self::shutdown): no start may commit after the
    /// channel that would answer for it has ended.
    closed: Arc<AtomicBool>,
}

impl Default for ProcessManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessManager {
    /// Builds an empty manager with the generic process scope.
    #[must_use]
    pub fn new() -> Self {
        Self::with_scope("process")
    }

    /// Builds an empty manager whose session ids start with `scope`.
    ///
    /// A daemon names the Computer and its connection generation, so an id is
    /// unique across Computers and reconnects; the Space names the Computer it
    /// serves in its own process.
    #[must_use]
    pub fn with_scope(scope: impl Into<String>) -> Self {
        Self {
            registry: Arc::new(Mutex::new(Registry::default())),
            ids: AtomicU64::new(0),
            scope: scope.into(),
            ended: None,
            closed: Arc::new(AtomicBool::new(false)),
            supervisors: Mutex::new(Vec::new()),
            unconfirmed: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    /// Reports every session's natural exit through `ended`.
    ///
    /// A daemon uses this so the Space stops counting a finished session as
    /// active work even when no read ever asks for its exit.
    #[must_use]
    pub fn with_exit_notice(
        mut self,
        ended: tokio::sync::mpsc::UnboundedSender<SessionEnded>,
    ) -> Self {
        self.ended = Some(ended);
        self
    }

    /// Reserves a start slot before any task serves the start.
    ///
    /// The record is in the same registry as the running sessions, so the
    /// concurrent bound counts it and every cancellation path can see it. A
    /// channel's reader calls this where it receives the frame, so a
    /// `StopRun` or a `Cancel` it serves next finds the start instead of
    /// nothing. `request` is the id of the frame that asked, when a channel
    /// did, so [`cancel_request`](Self::cancel_request) reaches this start.
    ///
    /// The ticket removes the record and kills any process the start already
    /// made when it is dropped without having answered.
    pub fn reserve_start(
        &self,
        bot: &str,
        run: &str,
        request: Option<u64>,
    ) -> Result<StartTicket, String> {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if self.closed.load(Ordering::SeqCst) {
            return Err("this Computer's channel has ended".to_owned());
        }
        // Reclaim first: a session whose process ended and whose output the
        // caller has already read in full must not hold a slot against the
        // next start. A committed start still owes its answer, so its record
        // stays until then.
        let unanswered: Vec<String> = registry
            .starting
            .iter()
            .filter(|(_, starting)| starting.committed)
            .map(|(id, _)| id.clone())
            .collect();
        // A committed start keeps its record until its answer is queued, so
        // only a read-out session of this Bot gives its slot away.
        registry.sessions.retain(|id, session| {
            unanswered.contains(id)
                || !(session.bot == bot && session.exited() && session.fully_read())
        });
        if registry.sessions_for_bot(bot) >= MAX_SESSIONS_PER_BOT {
            return Err(format!(
                "this Bot already runs {MAX_SESSIONS_PER_BOT} sessions on this Computer; stop one with process_stop first"
            ));
        }
        let id = format!(
            "{}-{}",
            self.scope,
            self.ids.fetch_add(1, Ordering::SeqCst) + 1
        );
        let cancelled = Arc::new(AtomicBool::new(false));
        let session = Arc::new(Mutex::new(None));
        registry.starting.insert(
            id.clone(),
            Starting {
                bot: bot.to_owned(),
                run: run.to_owned(),
                request,
                cancelled: Arc::clone(&cancelled),
                session: Arc::clone(&session),
                committed: false,
            },
        );
        Ok(StartTicket {
            registry: Arc::clone(&self.registry),
            closed: Arc::clone(&self.closed),
            id,
            bot: bot.to_owned(),
            run: run.to_owned(),
            cancelled,
            session,
            committed: false,
            answered: false,
        })
    }

    /// Starts one reserved session and returns its command's first output.
    ///
    /// The answer waits at most `request.wait` (capped at [`MAX_WAIT`]) for
    /// output or the command's exit. The start's record is registered before
    /// the command exists, so a cancellation that lands while it waits kills
    /// the tree and the start never commits. A successful return is a
    /// committed start that still owes its answer: the caller queues that
    /// answer through [`StartTicket::answer`], or drops the ticket to roll
    /// the session back.
    pub async fn start(
        &self,
        ticket: &mut StartTicket,
        runtime: &LocalRuntime,
        request: StartRequest<'_>,
    ) -> Result<ProcessReply, String> {
        debug_assert!(
            Arc::ptr_eq(&ticket.registry, &self.registry),
            "a ticket belongs to the manager that reserved it"
        );
        if request.command.trim().is_empty() {
            return Err("the command is empty".to_owned());
        }
        if self.closed.load(Ordering::SeqCst) || ticket.cancelled.load(Ordering::SeqCst) {
            return Err("the start was cancelled before it ran".to_owned());
        }
        // A Windows sandbox has no terminal: its restricted token serves the
        // pipe mode, so the request falls back and the answer says so.
        #[cfg(windows)]
        let (pty, note) = if request.pty {
            (
                false,
                Some(
                    "this Computer runs a managed session over pipes only, so the session has no terminal"
                        .to_owned(),
                ),
            )
        } else {
            (false, None)
        };
        #[cfg(not(windows))]
        let (pty, note) = (request.pty, None);
        let spawned = runtime
            .spawn_session(request.command, pty, request.env, request.secret_files)
            .await
            .map_err(|result| result.error.unwrap_or(result.output.text))?;
        // A session may only signal a leader it can name. The child handle is
        // still held here, so a leader whose identity the platform cannot read
        // is ended through that handle and the start is refused: a session
        // that could never vouch for its own process must not begin.
        #[cfg(target_os = "linux")]
        let start_time = match super::process::process_identity(spawned.pid) {
            super::process::Identity::Live(start_time) => Some(start_time),
            super::process::Identity::Gone | super::process::Identity::Unknown => {
                spawned.wait.refuse().await;
                return Err(UNIDENTIFIED.to_owned());
            }
        };
        #[cfg(target_os = "macos")]
        let birth = match super::darwin_process::birth(spawned.pid) {
            Some(birth) => Some(birth),
            None => {
                spawned.wait.refuse().await;
                return Err(UNIDENTIFIED.to_owned());
            }
        };
        let session = Arc::new(Session {
            id: ticket.id.clone(),
            bot: request.bot.to_owned(),
            run: request.run.to_owned(),
            command: request.command.to_owned(),
            pty,
            redactor: Mutex::new(spawned.redactor),
            _bridges: spawned.bridges,
            read_lock: tokio::sync::Mutex::new(()),
            #[cfg(feature = "daemon")]
            answer_lock: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(unix)]
            pid: spawned.pid,
            #[cfg(target_os = "linux")]
            start_time,
            #[cfg(target_os = "macos")]
            birth,
            kill_armed: AtomicBool::new(true),
            #[cfg(unix)]
            kill_pending: AtomicBool::new(false),
            #[cfg(unix)]
            retry_kill: Notify::new(),
            #[cfg(unix)]
            signal_pending: Mutex::new(None),
            #[cfg(unix)]
            kill_asked: Mutex::new(None),
            #[cfg(unix)]
            forced: AtomicBool::new(false),
            #[cfg(unix)]
            kill_sent: Mutex::new(None),
            sweep_skipped: AtomicBool::new(false),
            ended: self.ended.clone(),
            state: Mutex::new(SessionState::default()),
            notify: Notify::new(),
            input: tokio::sync::Mutex::new(None),
            last_read: Mutex::new(Cursors::default()),
            last_request: Mutex::new(Cursors::default()),
            _guards: Mutex::new(Some(spawned.guards)),
            #[cfg(windows)]
            job: Mutex::new(spawned.job),
            #[cfg(target_os = "macos")]
            tree: Mutex::new(spawned.tree),
            _pumps: Mutex::new(Vec::new()),
            pumps_expected: AtomicUsize::new(usize::MAX),
            pumps_done: AtomicUsize::new(0),
        });
        // Publish the process before any await: a cancellation that is
        // already waiting for this start can take and kill the tree now.
        *ticket
            .session
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(Arc::clone(&session));
        // The supervising task owns the `Child` from this point: every later
        // failure (a cancelled start, a broken terminal, a refused commit) only
        // asks it to end the tree, so no path is left without a supervisor.
        let supervisor = tokio::spawn(finish(
            Arc::clone(&session),
            spawned.wait,
            Arc::clone(&self.unconfirmed),
        ));
        // Finished supervisors are reaped here, outside the lock, so a panic
        // that never confirmed a tree is counted instead of dropped.
        let finished: Vec<tokio::task::JoinHandle<()>> = {
            let mut supervisors = self
                .supervisors
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let (finished, active): (Vec<_>, Vec<_>) = std::mem::take(&mut *supervisors)
                .into_iter()
                .partition(|handle| handle.is_finished());
            *supervisors = active;
            supervisors.push(supervisor);
            finished
        };
        for handle in finished {
            if handle.await.is_err() {
                self.unconfirmed.fetch_add(1, Ordering::SeqCst);
            }
        }
        if ticket.is_cancelled() {
            // A Cancel, a Run's end, or a channel stop that landed since the
            // spawn found nothing to take. The flag still says so: the tree
            // ends here, not when the first-output wait runs out.
            session.kill();
            return Err("the start was cancelled as its process appeared".to_owned());
        }
        let mut pumps = Vec::new();
        let mut expected = 0usize;
        #[cfg(unix)]
        {
            if let Some(master) = spawned.terminal {
                // SAFETY: the `AsyncFd` takes ownership of the master and keeps
                // it for its whole life, so its descriptor stays open and names
                // the same terminal.
                let terminal = unsafe { tokio::io::unix::AsyncFd::register(master) }
                    .map_err(|error| format!("cannot watch the session's terminal: {error}"))?;
                let terminal = Arc::new(terminal);
                *session.input.lock().await = Some(SessionInput::Terminal(Arc::clone(&terminal)));
                pumps.push(tokio::spawn(pump_terminal(
                    Arc::clone(&terminal),
                    Arc::clone(&session),
                )));
                expected += 1;
            }
        }
        if let Some(stream) = spawned.stdout {
            pumps.push(tokio::spawn(pump(
                stream,
                Arc::clone(&session),
                Stream::Stdout,
            )));
            expected += 1;
        }
        if let Some(stream) = spawned.stderr {
            pumps.push(tokio::spawn(pump(
                stream,
                Arc::clone(&session),
                Stream::Stderr,
            )));
            expected += 1;
        }
        if let Some(input) = spawned.stdin {
            *session.input.lock().await = Some(SessionInput::Pipe(input));
        }
        #[cfg(windows)]
        if let Some(input) = spawned.stdin_pipe {
            *session.input.lock().await =
                Some(SessionInput::WindowsPipe(tokio::fs::File::from_std(input)));
        }
        *session
            ._pumps
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = pumps;
        session.pumps_expected.store(expected, Ordering::SeqCst);
        let reply = match self
            .wait_for_output(&session, Cursors::default(), request.wait)
            .await
        {
            Ok(reply) => reply,
            Err(error) => return Err(error),
        };
        // The last word on the transaction: under the registry lock, the
        // start must still be reserved, uncancelled, and on a live channel.
        // A Run that ended while the first output was awaited wins here.
        if !self.commit_start(ticket, Arc::clone(&session)) {
            session.kill();
            return Err("the start was cancelled while it waited for output".to_owned());
        }
        let mut reply = reply;
        reply.note = note;
        Ok(reply)
    }

    /// Reserves and starts one session in one step.
    ///
    /// A Computer the Space runs in its own process has no channel to cancel a
    /// frame, so this convenience is all its runtime needs; the transaction is
    /// still the same one the daemon drives.
    pub async fn start_now(
        &self,
        runtime: &LocalRuntime,
        request: StartRequest<'_>,
    ) -> Result<ProcessReply, String> {
        let mut ticket = self.reserve_start(request.bot, request.run, None)?;
        let reply = self.start(&mut ticket, runtime, request).await?;
        // No channel queues this answer: the caller reads it at once.
        if !ticket.answer(|| true) {
            return Err(
                "this session was stopped while it started, so its answer was dropped".to_owned(),
            );
        }
        Ok(reply)
    }

    /// Commits one reserved start as a running session, or refuses.
    fn commit_start(&self, ticket: &mut StartTicket, session: Arc<Session>) -> bool {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(entry) = registry.starting.get_mut(&ticket.id) else {
            return false;
        };
        debug_assert!(Arc::ptr_eq(&entry.cancelled, &ticket.cancelled));
        if self.closed.load(Ordering::SeqCst)
            || ticket.cancelled.load(Ordering::SeqCst)
            || !entry.owns(Owner {
                bot: &ticket.bot,
                run: &ticket.run,
            })
        {
            registry.starting.remove(&ticket.id);
            return false;
        }
        // The record stays until the answer is queued, so a Cancel can still
        // refuse it.
        entry.committed = true;
        registry.sessions.insert(ticket.id.clone(), session);
        ticket.committed = true;
        true
    }

    /// Cancels the start one request asked for.
    ///
    /// A Cancel has nothing to answer, so a channel's reader serves it where
    /// it receives it, as it serves a Run's end. The flag refuses the start's
    /// commit and its answer; the reader's own cancellation branch is then
    /// only what makes a waiting start return sooner, not what keeps a
    /// cancelled start from being committed and answered in the same poll.
    /// A process the start already made is killed at once.
    pub fn cancel_request(&self, request: u64) {
        let started = {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let mut started = Vec::new();
            for starting in registry
                .starting
                .values_mut()
                .filter(|starting| starting.request == Some(request))
            {
                starting.cancelled.store(true, Ordering::SeqCst);
                if let Some(session) = starting
                    .session
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take()
                {
                    started.push(session);
                }
            }
            started
        };
        for session in started {
            session.kill();
        }
    }

    /// How many starts still owe their answer, for the tests.
    #[cfg(test)]
    pub(crate) fn starts_in_flight(&self) -> usize {
        let registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        registry.starting.len()
    }

    /// Whether this manager's channel has ended.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Reads one session's output, waiting up to `wait` for some.
    pub async fn read(
        &self,
        owner: Owner<'_>,
        session: &str,
        cursors: Cursors,
        wait: Duration,
    ) -> Result<ProcessReply, String> {
        let session = self.session(owner, session)?;
        self.wait_for_output(&session, cursors, wait).await
    }

    /// Writes text, or delivers one signal, into one session.
    pub async fn write(
        &self,
        owner: Owner<'_>,
        session: &str,
        input: Option<&str>,
        signal: Option<ProcessSignal>,
    ) -> Result<ProcessReply, String> {
        let (input, signal) = match (input, signal) {
            (Some(text), None) => (Some(text), None),
            (None, Some(signal)) => (None, Some(signal)),
            (None, None) => {
                return Err("a write delivers either input or one signal".to_owned());
            }
            (Some(_), Some(_)) => {
                return Err("a write delivers either input or one signal, not both".to_owned());
            }
        };
        if let Some(text) = input
            && text.len() > MAX_INPUT_BYTES
        {
            return Err(format!(
                "one write delivers at most {MAX_INPUT_BYTES} bytes"
            ));
        }
        let session = self.session(owner, session)?;
        let mut written = 0;
        let mut note = None;
        if let Some(text) = input {
            written = session.write_text(text).await?;
        } else if let Some(signal) = signal {
            session.signal(signal).await?;
            note = signal_note(cfg!(windows), session.pty, signal);
        }
        Ok(ProcessReply {
            session: session.id.clone(),
            stdout: Chunk::default(),
            stderr: Chunk::default(),
            exited: session.exited(),
            exit_code: None,
            signal: None,
            pty: session.pty,
            written,
            note,
        })
    }

    /// Stops one session and answers the output it had not delivered yet.
    ///
    /// The tree is asked to end again while the stop waits, so an identity
    /// the platform could not read a moment ago is retried. The record is
    /// removed only once the exit is recorded: a leader that outlived the
    /// stop's grace may still be running, and its record is what lets a later
    /// stop, the Run's end, or the channel's end still reach it.
    pub async fn stop(
        &self,
        owner: Owner<'_>,
        session: &str,
        cursors: Cursors,
    ) -> Result<ProcessReply, String> {
        let session = self.session(owner, session)?;
        // Signal the process tree before waiting on `read_lock`: a concurrent
        // `read(wait_ms)` holding `read_lock` wakes immediately once the exit
        // lands instead of stalling this stop for up to `MAX_WAIT` (30s).
        session.kill();
        let _read = session.read_lock.lock().await;
        let deadline = tokio::time::Instant::now() + STOP_GRACE;
        let mut ask_again = tokio::time::Instant::now();
        while !session.exited() {
            if tokio::time::Instant::now() >= ask_again {
                session.kill();
                ask_again = tokio::time::Instant::now() + KILL_RETRY;
            }
            let notified = session.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if session.exited() {
                break;
            }
            let remaining = deadline
                .min(ask_again)
                .saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(remaining, notified).await;
        }
        let redactor = session.refresh_redactor().await?;
        let reply = session.reply(cursors, &redactor)?;
        // The reply carries one snapshot of the exit, and the record goes only
        // when that same snapshot says the session ended: a second read could
        // disagree and leave the Space holding a record the Computer dropped.
        if reply.exited {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            registry.sessions.remove(&session.id);
        }
        session.remember_read(Cursors {
            stdout: reply.stdout.next_cursor,
            stderr: reply.stderr.next_cursor,
        });
        Ok(reply)
    }

    /// Lists the sessions one Run owns.
    pub async fn list(&self, owner: Owner<'_>) -> ProcessListReply {
        let registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut sessions: Vec<ProcessInfo> = registry
            .sessions
            .values()
            .filter(|session| session.owns(owner))
            .map(|session| {
                let state = session
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                ProcessInfo {
                    session: session.id.clone(),
                    command: session.command.clone(),
                    pty: session.pty,
                    exited: state.exited,
                    stdout_cursor: state.stdout.retained_start(),
                    stderr_cursor: state.stderr.retained_start(),
                }
            })
            .collect();
        sessions.sort_by(|left, right| left.session.cmp(&right.session));
        ProcessListReply { sessions }
    }

    /// Ends every session one Run owns, and forgets its records.
    ///
    /// The Space sends this after the Run ended. It cannot wait for the exits:
    /// it runs where the Run's terminal event was observed, so it signals the
    /// trees and lets their own tasks record the endings. The records are
    /// removed here, because a cancelled Run's unread output, private files,
    /// and slots must not outlive it: its Model is never going to read them.
    pub fn cancel_run(&self, owner: Owner<'_>) {
        let (removed, started): (Vec<Arc<Session>>, Vec<Arc<Session>>) = {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let ids: Vec<String> = registry
                .sessions
                .iter()
                .filter(|(_, session)| session.owns(owner))
                .map(|(id, _)| id.clone())
                .collect();
            let removed = ids
                .into_iter()
                .filter_map(|id| registry.sessions.remove(&id))
                .collect();
            // A start whose answer has not named a session yet is cancelled
            // here: if its process already exists, take it and kill it; if it
            // does not, the flag makes the start refuse to spawn or commit.
            let tokens: Vec<String> = registry
                .starting
                .iter()
                .filter(|(_, starting)| starting.owns(owner))
                .map(|(id, _)| id.clone())
                .collect();
            let mut started = Vec::new();
            for token in tokens {
                if let Some(entry) = registry.starting.remove(&token) {
                    entry.cancelled.store(true, Ordering::SeqCst);
                    if let Some(session) = entry
                        .session
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .take()
                    {
                        started.push(session);
                    }
                }
            }
            (removed, started)
        };
        for session in removed.into_iter().chain(started) {
            session.kill();
        }
    }

    /// Ends every session this manager owns, and refuses later starts.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let (sessions, started): (Vec<Arc<Session>>, Vec<Arc<Session>>) = {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let sessions = registry.sessions.values().cloned().collect();
            let mut started = Vec::new();
            for (_, entry) in registry.starting.drain() {
                entry.cancelled.store(true, Ordering::SeqCst);
                if let Some(session) = entry
                    .session
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take()
                {
                    started.push(session);
                }
            }
            (sessions, started)
        };
        for session in sessions.into_iter().chain(started) {
            session.kill();
        }
    }

    /// Ends every session and waits for each tree to be reaped.
    ///
    /// The daemon uses this at the end of its channel: a kill is a request to
    /// the task that owns the `Child`, and the runtime stops running tasks once
    /// this returns, so the request must be answered before then.
    /// Ends every session, waits for each tree, and reports what it could not
    /// confirm.
    ///
    /// The count is the number of trees whose supervisor did not finish within
    /// the grace, or panicked: a caller must treat a non-zero answer as "a tree
    /// may still run on this machine", not as a tree that ended.
    pub async fn shutdown_and_wait(&self) -> usize {
        self.shutdown();
        let supervisors: Vec<tokio::task::JoinHandle<()>> = std::mem::take(
            &mut *self
                .supervisors
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        // The wait is not detached: every supervisor ends because a leader the
        // platform cannot name is force-stopped after the stop grace, so this
        // returns only once each tree has been reaped or its failure counted.
        let mut unconfirmed = 0;
        for supervisor in supervisors {
            if supervisor.await.is_err() {
                unconfirmed += 1;
            }
        }
        // Read after the waits: a supervisor that counted its own skipped
        // sweep while this was running must be part of the answer.
        unconfirmed + self.unconfirmed.load(Ordering::SeqCst)
    }

    /// Returns one session after checking the caller owns it.
    fn session(&self, owner: Owner<'_>, id: &str) -> Result<Arc<Session>, String> {
        if id.is_empty() || id.len() > MAX_SESSION_ID_BYTES {
            return Err("this Computer has no such session".to_owned());
        }
        let registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(session) = registry.sessions.get(id) else {
            return Err(format!(
                "this Computer has no session {id:?} for this Run; it may have ended or the Computer reconnected"
            ));
        };
        if !session.owns(owner) {
            return Err(format!(
                "session {id:?} belongs to another Run, so this Computer will not use it"
            ));
        }
        Ok(Arc::clone(session))
    }

    /// Signals an owned session to end before waiting on `answer_lock`.
    ///
    /// A concurrent `ProcessRead(wait_ms)` holds `answer_lock` and `read_lock`
    /// while waiting for output; triggering `session.kill()` up front wakes
    /// that read as soon as the process exits so `ProcessStop` does not stall
    /// behind a 30-second wait while still preserving commit/enqueue order.
    #[cfg(feature = "daemon")]
    pub(crate) fn request_stop(&self, owner: Owner<'_>, session: &str) {
        if let Ok(session) = self.session(owner, session) {
            session.kill();
        }
    }

    /// Serializes one session answer from generation through channel enqueue.
    ///
    /// A read or stop commits its next cursor inside the manager; the daemon
    /// then queues the reply. Holding this guard across both keeps the queue
    /// order equal to the commit order, so a stale reply can never overwrite
    /// the Space's newer boundary.
    #[cfg(feature = "daemon")]
    pub(crate) async fn answer_guard(
        &self,
        owner: Owner<'_>,
        session: &str,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
        let session = self.session(owner, session)?;
        Ok(Arc::clone(&session.answer_lock).lock_owned().await)
    }

    /// Waits up to `wait` for output or the session's end, then answers.
    async fn wait_for_output(
        &self,
        session: &Arc<Session>,
        cursors: Cursors,
        wait: Duration,
    ) -> Result<ProcessReply, String> {
        let _read = session.read_lock.lock().await;
        let wait = wait.min(MAX_WAIT);
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let notified = session.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if session.has_output(cursors) || session.exited() {
                break;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(remaining, notified).await;
        }
        // Refresh after the wait: a start's `wait_ms` and a read's wait are
        // exactly the window in which a CLI can replace its login and print a
        // new token. The answer's redaction set must include that token.
        let redactor = session.refresh_redactor().await?;
        let reply = session.reply(cursors, &redactor)?;
        session.remember_read(Cursors {
            stdout: reply.stdout.next_cursor,
            stderr: reply.stderr.next_cursor,
        });
        Ok(reply)
    }
}

impl Drop for ProcessManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// One reserved start, from its reservation to its answer.
///
/// A ticket that is dropped before its answer is queued rolls the start back:
/// it removes the record and kills the process the start may already have
/// made. That covers a start future the daemon drops on a stop or a
/// cancellation, one that fails after spawning, and a committed start whose
/// answer was never queued.
pub struct StartTicket {
    /// The manager's registry and its closed flag: the ticket owns them so it
    /// can move into the task that serves the start.
    registry: Arc<Mutex<Registry>>,
    closed: Arc<AtomicBool>,
    id: String,
    bot: String,
    run: String,
    cancelled: Arc<AtomicBool>,
    /// The process this start made, once it exists.
    session: Arc<Mutex<Option<Arc<Session>>>>,
    /// Set by a successful commit: the manager holds the session.
    committed: bool,
    /// Set once the answer was queued: the start is no longer this ticket's
    /// to roll back.
    answered: bool,
}

impl StartTicket {
    /// The session id this start reserved.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Whether every cancellation path has already refused this start.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Queues the committed start's answer through `enqueue`, or rolls the
    /// start back and answers `false`.
    ///
    /// The decision and the enqueue are one step against the registry. A
    /// Cancel the reader served before it refuses the answer here; one served
    /// after it is too late for a Space that already dropped its request. A
    /// queue that cannot take the answer rolls the start back too: the Space
    /// would never learn the session's id, so nothing else could stop it.
    pub fn answer(&mut self, enqueue: impl FnOnce() -> bool) -> bool {
        debug_assert!(
            self.committed && !self.answered,
            "only a committed start answers"
        );
        let sent = {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            // A Run's end or a channel's stop removes the record; a Cancel
            // turns the flag; the manager's close refuses every answer. The
            // queue is asked under the same lock, so no Cancel lands between
            // the check and the answer.
            let committed = registry
                .starting
                .get(&self.id)
                .is_some_and(|starting| starting.committed)
                && registry.sessions.contains_key(&self.id);
            let allowed = committed
                && !self.closed.load(Ordering::SeqCst)
                && !self.cancelled.load(Ordering::SeqCst);
            let sent = allowed && enqueue();
            registry.starting.remove(&self.id);
            sent
        };
        if !sent {
            self.rollback();
        }
        self.answered = sent;
        sent
    }

    /// Ends the session a start that will not be answered made.
    ///
    /// A cancellation may have removed the record and killed the process
    /// already; killing again through a spent session is harmless, and the
    /// tree kill is idempotent.
    fn rollback(&mut self) {
        let registered = self
            .committed
            .then(|| {
                self.registry
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .sessions
                    .remove(&self.id)
            })
            .flatten();
        self.committed = false;
        let started = registered.or_else(|| {
            self.session
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
        });
        if let Some(session) = started {
            session.kill();
        }
    }
}

impl Drop for StartTicket {
    fn drop(&mut self) {
        if self.answered {
            return;
        }
        self.cancelled.store(true, Ordering::SeqCst);
        {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            registry.starting.remove(&self.id);
        }
        self.rollback();
    }
}

/// Returns the note one signal's answer carries, when it has one.
///
/// Only an interrupt can end a session's whole tree on a platform without a
/// console: an end-of-file closes the input and leaves the process running, so
/// it carries no note.
fn signal_note(windows: bool, pty: bool, signal: ProcessSignal) -> Option<String> {
    match signal {
        ProcessSignal::Interrupt => interrupt_note(windows, pty),
        ProcessSignal::Eof => None,
    }
}

/// Returns the note an interrupt answers on a platform without a console.
///
/// A Windows pipe session cannot receive Ctrl-C the way a terminal can, so
/// the interrupt ends its whole process tree. The reply says so: the Model
/// must not keep reading a session it just killed.
fn interrupt_note(windows: bool, pty: bool) -> Option<String> {
    (windows && !pty).then(|| {
        "on this platform an interrupt ends the session's whole process tree, so the session has ended"
            .to_owned()
    })
}

/// Builds one answer chunk from a ring.
///
/// `closed` is the stream's write side. The end marker is a property of this
/// page: it is true only when the write side is closed *and* the cursor this
/// page stops at is the stream's last byte. A closed stream can still have
/// unread pages, and a page that ends inside a multi-byte character is not the
/// end of the text: only the page that takes in the last byte may flush an
/// incomplete sequence, so the character is carried to the next page instead
/// of being replaced in the middle of the stream. A page the decoder leaves
/// early, at an invalid byte, is not the end either: the bytes it left wait
/// for the next page even though this one took in every remaining byte.
fn chunk(
    ring: &Ring,
    cursor: u64,
    budget: usize,
    closed: bool,
    redactor: &super::cli_bridge::Redactor,
) -> Result<Chunk, String> {
    let (mut start, mut bytes, mut lost) = ring.read(cursor, budget)?;
    // When the 512 KiB ring evicted bytes before `start`, the retained prefix
    // can begin with the trailing `L - 1` bytes of a bridged credential whose
    // leading bytes were dropped. Probe directly from the ring (even when this
    // stream's remaining `budget` is small or zero) and advance past any
    // leading partial suffix (and any full match it straddles) so the tail is
    // never emitted in plaintext on this or a subsequent read.
    if lost > 0 && !redactor.is_empty() && !ring.bytes.is_empty() {
        let max_probe = redactor.max_leading_probe_bytes();
        let cont = ring
            .bytes
            .iter()
            .take(3)
            .take_while(|&&byte| (byte & 0xC0) == 0x80)
            .count();
        let probe_len = cont.saturating_add(max_probe).min(ring.bytes.len());
        let probe: Vec<u8> = ring.bytes.iter().take(probe_len).copied().collect();
        let probe_reaches_last = start + probe.len() as u64 == ring.total;
        let (probe_decoded, probe_consumed) = decode(&probe[cont..], closed && probe_reaches_last);
        let leading = redactor.leading_partial_len(&probe_decoded);
        if leading > 0 {
            let cut = redactor.trim_point(&probe_decoded, leading);
            let cut_raw = if cut == probe_decoded.len() {
                probe_consumed
            } else {
                raw_prefix_len(&probe[cont..], cut)
            };
            let skip_raw = cont + cut_raw;
            start += skip_raw as u64;
            lost += skip_raw as u64;
            let (_re_start, re_bytes, _re_lost) = ring.read(start, budget)?;
            bytes = re_bytes;
        }
    }
    let reaches_last = start + bytes.len() as u64 == ring.total;
    let at_stream_end = closed && reaches_last;
    let (decoded, consumed) = decode(&bytes, at_stream_end);
    let decoded_len = decoded.len();
    // A bridged credential never leaves this Computer. The scrubbed prefix
    // covers fewer raw bytes when a token could still be completed by the
    // next read, so the cursor stops where the answer stopped.
    let (text, covered) = redactor.scrub_prefix(&decoded, at_stream_end);
    // A replacement character costs three text bytes for one or more raw
    // bytes, so a withheld prefix's text length is not its raw length. The
    // whole decoded page is the ordinary case; only a withheld tail needs the
    // raw position behind the answered text.
    let consumed = if covered == decoded_len {
        consumed
    } else {
        raw_prefix_len(&bytes, covered)
    };
    let next_cursor = if bytes.is_empty() && lost > 0 {
        start
    } else {
        start + consumed as u64
    };
    let at_end = closed && next_cursor == ring.total;
    Ok(Chunk {
        cursor,
        next_cursor,
        text,
        lost_bytes: lost,
        at_end,
    })
}

/// Decodes one stream's bytes, keeping an incomplete character for later.
///
/// A read answers text, so a byte sequence that ends in the middle of one
/// character waits for the rest of it instead of returning a replacement. An
/// invalid sequence that cannot become a character is replaced and passed on,
/// so a binary stream cannot stall the cursor.
fn decode(bytes: &[u8], at_end: bool) -> (String, usize) {
    if bytes.is_empty() {
        return (String::new(), 0);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => (text.to_owned(), bytes.len()),
        Err(error) => {
            let valid = error.valid_up_to();
            match error.error_len() {
                // A sequence that can never be valid: replace it and continue.
                Some(length) => {
                    let end = (valid + length).min(bytes.len());
                    (String::from_utf8_lossy(&bytes[..end]).into_owned(), end)
                }
                // An unfinished sequence at the end: keep it for the next read,
                // unless the stream is over and it will never finish.
                None if at_end => (String::from_utf8_lossy(bytes).into_owned(), bytes.len()),
                None => (String::from_utf8_lossy(&bytes[..valid]).into_owned(), valid),
            }
        }
    }
}

/// Returns the raw byte count behind the first `text_len` bytes of a decode.
///
/// [`decode`] answers one page at a time: a valid prefix, then at most one
/// replacement character for an invalid sequence, and then it stops. The
/// mapping is one-to-one except for that replacement, which costs three text
/// bytes for one or more raw bytes. A redaction that withholds a tail answers
/// fewer text bytes than the page holds, so the cursor needs this position.
fn raw_prefix_len(bytes: &[u8], text_len: usize) -> usize {
    if bytes.is_empty() || text_len == 0 {
        return 0;
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => text_len.min(bytes.len()),
        Err(error) => {
            let valid = error.valid_up_to();
            if text_len <= valid {
                return text_len;
            }
            match error.error_len() {
                Some(length) => {
                    let end = (valid + length).min(bytes.len());
                    let replacement_end = valid + '\u{fffd}'.len_utf8();
                    // A caller only stops on a character boundary, so a length
                    // inside the replacement cannot happen; answer the bytes
                    // before it rather than past it.
                    if text_len < replacement_end {
                        valid
                    } else {
                        end
                    }
                }
                None => valid,
            }
        }
    }
}

/// Whether one counted value is zero, for `skip_serializing_if`.
fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// Whether a process with this id still exists, by the platform's own account.
///
/// Only the tests use it, in place of a filesystem such as `/proc`: a
/// platform without it would answer "gone" for every process, and a test
/// that relies on the file would prove nothing there.
#[cfg(test)]
pub(crate) fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: signal zero checks that the process exists and changes
        // nothing about it. A refusal other than "no such process" means the
        // process is there and belongs to someone else.
        let result = unsafe { libc::kill(pid as i32, 0) };
        result == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::STILL_ACTIVE;
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: the call takes a process id and flags only, and answers an
        // owned handle or null.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return false;
        }
        let mut code = 0;
        // SAFETY: `process` is the live handle this function just opened and
        // `code` is a valid `u32` for the API to fill.
        let queried = unsafe { GetExitCodeProcess(process, &mut code) };
        // SAFETY: the handle is owned here and is not used after this call.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(process) };
        queried != 0 && code == STILL_ACTIVE as u32
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// Waits until a file names a process id, and returns it.
///
/// Only the tests use it. A command creates its pid file before it writes the
/// id, so a test that only waits for the file to exist can read it empty.
#[cfg(test)]
pub(crate) async fn wait_for_pid(path: &std::path::Path) -> u32 {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session's process names itself in {path:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits until no process has this id any more. Only the tests use it.
#[cfg(test)]
pub(crate) async fn wait_for_exit(pid: u32) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while process_alive(pid) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the process {pid} ends before the test's deadline"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::super::LocalRuntime;
    use super::{
        Cursors, MAX_SESSIONS_PER_BOT, Owner, ProcessManager, StartRequest, wait_for_exit,
        wait_for_pid,
    };
    use crate::channel::ProcessSignal;
    use std::time::Duration;

    /// Builds a managed runtime inside one temporary workspace.
    fn workspace() -> (tempfile::TempDir, LocalRuntime) {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let runtime = LocalRuntime::new(directory.path()).expect("a managed runtime");
        (directory, runtime)
    }

    #[tokio::test]
    async fn a_cursor_reads_each_byte_once() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf 'one'; sleep 0.2; printf 'two'",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let mut cursors = Cursors::default();
        let mut text = reply.stdout.text.clone();
        cursors.stdout = reply.stdout.next_cursor;
        for _ in 0..20 {
            let reply = manager
                .read(owner, &reply.session, cursors, Duration::from_secs(5))
                .await
                .expect("the session reads");
            text.push_str(&reply.stdout.text);
            cursors.stdout = reply.stdout.next_cursor;
            if reply.exited {
                break;
            }
        }
        assert_eq!(text, "onetwo");
        assert!(manager.list(owner).await.sessions[0].exited);
    }

    #[tokio::test]
    async fn an_exit_wakes_a_waiting_read() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "sleep 0.1",
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let started_at = std::time::Instant::now();
        let reply = manager
            .read(
                owner,
                &started.session,
                Cursors::default(),
                Duration::from_secs(10),
            )
            .await
            .expect("the session reads");
        assert!(reply.exited, "the exit wakes the read");
        assert!(
            started_at.elapsed() < Duration::from_secs(5),
            "the read returns when the process ends, not when its wait expires"
        );
    }

    #[tokio::test]
    async fn a_ninth_session_for_one_bot_is_refused() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let mut sessions = Vec::new();
        for _ in 0..8 {
            let reply = manager
                .start_now(
                    &runtime,
                    StartRequest {
                        bot: owner.bot,
                        run: owner.run,
                        command: "sleep 30",
                        pty: false,
                        wait: Duration::from_millis(0),
                        env: &[],
                        secret_files: &[],
                    },
                )
                .await
                .expect("the session starts");
            sessions.push(reply.session);
        }
        let refused = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "sleep 30",
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await;
        assert!(refused.is_err(), "the ninth session is refused");
        for session in sessions {
            let _ = manager.stop(owner, &session, Cursors::default()).await;
        }
    }

    #[tokio::test]
    async fn a_stop_kills_the_whole_process_tree() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let marker = _directory.path().join("alive");
        let ready = _directory.path().join("ready");
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: &format!(
                        // A double fork detaches the descendant from the
                        // session's direct child chain on every one of this
                        // crate's Unix platforms; `setsid(1)` is not portable.
                        "( sh -c 'echo ready > {}; sleep 0.6; echo alive > {}' >/dev/null 2>&1 & ); sleep 30",
                        ready.display(),
                        marker.display()
                    ),
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        // Wait until the descendant exists before stopping: the stop kills the
        // tree it can observe, and a process forked after that snapshot is the
        // kernel's race, not the session's.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !ready.exists() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session's descendant starts"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        manager
            .stop(owner, &reply.session, Cursors::default())
            .await
            .expect("the session stops");
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(
            !marker.exists(),
            "a stopped session leaves no descendant alive, including one in its own session"
        );
    }

    #[tokio::test]
    async fn an_eof_signal_closes_a_pipe_session_input() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "cat",
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        manager
            .write(owner, &reply.session, Some("hello\n"), None)
            .await
            .expect("the session receives input");
        manager
            .write(owner, &reply.session, None, Some(ProcessSignal::Eof))
            .await
            .expect("the session receives end-of-file");
        let mut cursors = Cursors::default();
        let mut text = String::new();
        for _ in 0..20 {
            let reply = manager
                .read(owner, &reply.session, cursors, Duration::from_secs(5))
                .await
                .expect("the session reads");
            text.push_str(&reply.stdout.text);
            cursors.stdout = reply.stdout.next_cursor;
            if reply.exited {
                break;
            }
        }
        assert_eq!(text, "hello\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_windows_pipe_interrupt_says_that_it_ended_the_session() {
        assert!(
            super::interrupt_note(true, false).is_some_and(|note| note.contains("process tree")),
            "the Model must hear that the interrupt ended the session"
        );
        assert!(
            super::interrupt_note(true, true).is_none(),
            "a terminal delivers Ctrl-C through its line discipline"
        );
        assert!(
            super::interrupt_note(false, false).is_none(),
            "a Unix pipe session's process group receives SIGINT"
        );
        assert!(
            super::signal_note(true, false, ProcessSignal::Eof).is_none(),
            "an end-of-file ends no tree, so its answer carries no termination note"
        );
        assert!(
            super::signal_note(true, false, ProcessSignal::Interrupt).is_some(),
            "only the interrupt announces the tree ending"
        );
    }

    /// Two managers never make the same session id: the Space keys its
    /// records by id, so a reconnect's session must not overwrite a record
    /// and a withheld window the previous connection left behind.
    #[tokio::test]
    async fn managers_with_different_scopes_never_share_an_id() {
        let (_directory, runtime) = workspace();
        let first = ProcessManager::with_scope("computer-a");
        let second = ProcessManager::with_scope("computer-b");
        let request = || StartRequest {
            bot: "bot-1",
            run: "run-1",
            command: "true",
            pty: false,
            wait: Duration::from_millis(0),
            env: &[],
            secret_files: &[],
        };
        let a = first
            .start_now(&runtime, request())
            .await
            .expect("the start");
        let b = second
            .start_now(&runtime, request())
            .await
            .expect("the start");
        assert!(a.session.starts_with("computer-a-"), "{a:?}");
        assert!(b.session.starts_with("computer-b-"), "{b:?}");
        assert_ne!(a.session, b.session, "two managers share an id");
    }

    /// A cancelled Run takes its session records with it: unread output,
    /// private files, and slots must not outlive the Run whose Model will
    /// never read them.
    #[tokio::test]
    async fn a_cancelled_run_leaves_no_session_records() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let mut started = Vec::new();
        for _ in 0..3 {
            let reply = manager
                .start_now(
                    &runtime,
                    StartRequest {
                        bot: owner.bot,
                        run: owner.run,
                        command: "sleep 30",
                        pty: false,
                        wait: Duration::from_millis(0),
                        env: &[],
                        secret_files: &[],
                    },
                )
                .await
                .expect("the session starts");
            started.push(reply.session);
        }
        assert_eq!(manager.list(owner).await.sessions.len(), 3);
        manager.cancel_run(owner);
        assert!(
            manager.list(owner).await.sessions.is_empty(),
            "a cancelled Run's records are removed at once"
        );
        assert!(
            manager.session(owner, &started[0]).is_err(),
            "a removed session can no longer be named"
        );
    }

    /// A Cancel is part of the start's transaction, not only a branch its
    /// task happens to poll first. Served while the start waits for its first
    /// output, it reaches the start through the manager alone: the process is
    /// killed, the commit refuses, and no record stays.
    #[tokio::test]
    async fn a_cancel_before_the_commit_rolls_the_start_back() {
        let (directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let pid_file = directory.path().join("pid");
        let mut ticket = manager
            .reserve_start(owner.bot, owner.run, Some(9))
            .expect("the slot is reserved");
        let command = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
        let starting = manager.start(
            &mut ticket,
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &command,
                pty: false,
                wait: Duration::from_secs(2),
                env: &[],
                secret_files: &[],
            },
        );
        tokio::pin!(starting);
        // The start runs until it waits for output; the reader serves the
        // Cancel for its request then.
        let cancel = async {
            let pid = wait_for_pid(&pid_file).await;
            manager.cancel_request(9);
            pid
        };
        let (started, pid) = tokio::join!(starting, cancel);
        let refused = started.expect_err("a cancelled start never commits");
        assert!(refused.contains("cancelled"), "{refused}");
        assert_eq!(
            manager.starts_in_flight(),
            0,
            "the refused start leaves no reserved record"
        );
        assert!(
            manager.list(owner).await.sessions.is_empty(),
            "no session is registered"
        );
        wait_for_exit(pid).await;
    }

    /// A Cancel served after the commit and before the answer is queued
    /// refuses that answer and rolls the committed session back. The Space
    /// never hears the session's id, so nothing could have stopped it later.
    #[tokio::test]
    async fn a_cancel_after_the_commit_refuses_the_answer() {
        let (directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let pid_file = directory.path().join("pid");
        let mut ticket = manager
            .reserve_start(owner.bot, owner.run, Some(9))
            .expect("the slot is reserved");
        let reply = manager
            .start(
                &mut ticket,
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: &format!(
                        "echo $$ > '{}'; echo ready; exec sleep 30",
                        pid_file.display()
                    ),
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the start commits once its first output arrives");
        assert!(!reply.exited, "the committed session is running");
        let pid = wait_for_pid(&pid_file).await;
        assert_eq!(
            manager.list(owner).await.sessions.len(),
            1,
            "the committed session is registered"
        );
        // The reader serves the Cancel now: after the commit, before the
        // answer is queued.
        manager.cancel_request(9);
        let mut queued = false;
        assert!(
            !ticket.answer(|| {
                queued = true;
                true
            }),
            "the answer of a cancelled start is refused"
        );
        assert!(!queued, "the Space never receives the session's id");
        assert!(
            manager.list(owner).await.sessions.is_empty(),
            "the committed session is rolled back"
        );
        assert_eq!(manager.starts_in_flight(), 0);
        wait_for_exit(pid).await;
    }

    /// Reclaiming a finished, fully read session happens before the concurrent
    /// limit is judged, so eight finished sessions cannot block the next one.
    #[tokio::test]
    async fn finished_sessions_are_reclaimed_before_the_limit_is_judged() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        for _ in 0..MAX_SESSIONS_PER_BOT {
            manager
                .start_now(
                    &runtime,
                    StartRequest {
                        bot: owner.bot,
                        run: owner.run,
                        command: "true",
                        pty: false,
                        wait: Duration::from_millis(0),
                        env: &[],
                        secret_files: &[],
                    },
                )
                .await
                .expect("the session starts");
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let listed = manager.list(owner).await.sessions;
            if listed.len() == MAX_SESSIONS_PER_BOT && listed.iter().all(|info| info.exited) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "every finished session records its exit"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let next = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "true",
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await;
        assert!(
            next.is_ok(),
            "a finished session no longer holds a slot: {next:?}"
        );
    }

    /// The private files a session's command reads end with the command, even
    /// while its record waits for a later read.
    #[tokio::test]
    async fn an_exited_session_releases_its_private_files() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    // The command lingers after printing, so the file is
                    // observably present while it runs and gone after it ends.
                    command: "printf '%s' \"$NEHA_TEST_SECRET\"; sleep 1",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[("NEHA_TEST_SECRET".to_owned(), "delivered-value".to_owned())],
                },
            )
            .await
            .expect("the session starts");
        let path = reply.stdout.text.trim().to_owned();
        assert!(
            std::path::Path::new(&path).exists(),
            "the command reads its private file while it runs: {path:?}"
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !manager.list(owner).await.sessions[0].exited {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session's command exits"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            !std::path::Path::new(&path).exists(),
            "the exit removes the private file: {path:?}"
        );
    }

    /// A bridged credential never reaches the Model through a session read.
    ///
    /// The shell reads the staged login file, which is exactly what a Bot
    /// would do after a prompt injection; the answer must carry the marker,
    /// not the token. The staged copy goes with the session.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_bridged_credential_is_redacted_from_a_session_read() {
        use std::collections::BTreeSet;

        use neha::surface::CliBridge;

        use super::super::ReadIsolation;

        let home = tempfile::tempdir().expect("a temporary home");
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        std::fs::write(
            &login,
            r#"{"tokens":{"access_token":"access-token-0123456789"}}"#,
        )
        .unwrap();
        let (_directory, runtime) = workspace();
        let runtime = runtime
            .with_read_isolation(ReadIsolation::for_home(home.path()))
            .with_cli_bridges(BTreeSet::from([CliBridge::Codex]));
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "cat \"$CODEX_HOME/auth.json\"; sleep 1",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        assert!(
            !reply.stdout.text.contains("access-token-0123456789"),
            "the token reached the Model: {:?}",
            reply.stdout.text
        );
        assert!(
            reply
                .stdout
                .text
                .contains(super::super::cli_bridge::REDACTED),
            "the answer names the redaction: {:?}",
            reply.stdout.text
        );
        let _ = manager
            .stop(owner, &reply.session, Cursors::default())
            .await;
    }

    /// A cursor inside a credential would answer the token's remainder after
    /// the match, so the daemon refuses every cursor it did not hand out.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_read_cursor_inside_a_redacted_token_is_refused() {
        use std::collections::BTreeSet;

        use neha::surface::CliBridge;

        use super::super::ReadIsolation;

        let home = tempfile::tempdir().expect("a temporary home");
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        let contents = r#"{"tokens":{"access_token":"access-token-0123456789"}}"#;
        std::fs::write(&login, contents).unwrap();
        let (_directory, runtime) = workspace();
        let runtime = runtime
            .with_read_isolation(ReadIsolation::for_home(home.path()))
            .with_cli_bridges(BTreeSet::from([CliBridge::Codex]));
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "cat \"$CODEX_HOME/auth.json\"; sleep 1",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        assert!(
            !reply.stdout.text.contains("access-token-0123456789"),
            "the token reached the Model: {:?}",
            reply.stdout.text
        );
        // The token begins at this raw byte. Starting one byte later would
        // answer the rest of it without a whole match to replace.
        let token_start = contents.find("access-token-0123456789").unwrap();
        assert!(token_start > 0);
        let inside = Cursors {
            stdout: token_start as u64 + 1,
            stderr: 0,
        };
        let refused = manager
            .read(owner, &reply.session, inside, Duration::ZERO)
            .await;
        let error = refused.expect_err("a cursor inside the token is refused");
        assert!(error.contains("cursor"), "{error}");
        assert!(!error.contains("ccess-token"), "{error}");
        // The boundary the answer left is still readable, and a lost answer
        // can be retried from the cursor its request named.
        let again = manager
            .read(
                owner,
                &reply.session,
                Cursors {
                    stdout: reply.stdout.next_cursor,
                    stderr: 0,
                },
                Duration::from_secs(2),
            )
            .await
            .expect("the answered boundary is readable");
        assert!(
            !again.stdout.text.contains("ccess-token"),
            "{:?}",
            again.stdout.text
        );
        let _ = manager
            .stop(
                owner,
                &reply.session,
                Cursors {
                    stdout: again.stdout.next_cursor,
                    stderr: 0,
                },
            )
            .await;
    }

    /// A coding agent may refresh its token during a session; the staged file
    /// is re-read before each answer so the new value is scrubbed too.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_session_rescans_its_staged_login_before_each_read() {
        use std::collections::BTreeSet;

        use neha::surface::CliBridge;

        use super::super::ReadIsolation;

        let home = tempfile::tempdir().expect("a temporary home");
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        std::fs::write(
            &login,
            r#"{"tokens":{"access_token":"old-token-0123456789"}}"#,
        )
        .unwrap();
        let (_directory, runtime) = workspace();
        let runtime = runtime
            .with_read_isolation(ReadIsolation::for_home(home.path()))
            .with_cli_bridges(BTreeSet::from([CliBridge::Codex]));
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf '%s\n' \"$CODEX_HOME\"; cat \"$CODEX_HOME/auth.json\"; sleep 1; cat \"$CODEX_HOME/auth.json\"",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let staged = reply
            .stdout
            .text
            .lines()
            .next()
            .expect("the staged directory is named")
            .to_owned();
        assert!(
            !reply.stdout.text.contains("old-token-0123456789"),
            "the old token reached the Model: {:?}",
            reply.stdout.text
        );
        // The test plays the CLI replacing its read-only copy with a refreshed
        // login before the session prints it again.
        let staged_login = std::path::Path::new(&staged).join("auth.json");
        std::fs::set_permissions(
            &staged_login,
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )
        .unwrap();
        std::fs::write(
            &staged_login,
            r#"{"tokens":{"access_token":"new-token-0123456789"}}"#,
        )
        .unwrap();
        let read = manager
            .read(
                owner,
                &reply.session,
                Cursors {
                    stdout: reply.stdout.next_cursor,
                    stderr: 0,
                },
                Duration::from_secs(3),
            )
            .await
            .expect("the refreshed login is read");
        assert!(
            !read.stdout.text.contains("new-token-0123456789"),
            "the refreshed token reached the Model: {:?}",
            read.stdout.text
        );
        assert!(
            read.stdout
                .text
                .contains(super::super::cli_bridge::REDACTED),
            "the refreshed token is named as redacted: {:?}",
            read.stdout.text
        );
        let _ = manager
            .stop(
                owner,
                &reply.session,
                Cursors {
                    stdout: read.stdout.next_cursor,
                    stderr: 0,
                },
            )
            .await;
    }

    /// A staged login that becomes unreadable fails the answer closed instead
    /// of answering with the old redaction set.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_session_whose_staged_login_cannot_be_read_withholds_its_answer() {
        use std::collections::BTreeSet;

        use neha::surface::CliBridge;

        use super::super::ReadIsolation;

        let home = tempfile::tempdir().expect("a temporary home");
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        std::fs::write(
            &login,
            r#"{"tokens":{"access_token":"old-token-0123456789"}}"#,
        )
        .unwrap();
        let (_directory, runtime) = workspace();
        let runtime = runtime
            .with_read_isolation(ReadIsolation::for_home(home.path()))
            .with_cli_bridges(BTreeSet::from([CliBridge::Codex]));
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf '%s\\n' \"$CODEX_HOME\"; printf 'ready\\n'; sleep 1; cat \"$CODEX_HOME/auth.json\"",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let staged = reply.stdout.text.lines().next().unwrap().to_owned();
        std::fs::remove_file(std::path::Path::new(&staged).join("auth.json")).unwrap();
        let refused = tokio::time::timeout(
            Duration::from_secs(5),
            manager.read(
                owner,
                &reply.session,
                Cursors {
                    stdout: reply.stdout.next_cursor,
                    stderr: 0,
                },
                Duration::from_secs(3),
            ),
        )
        .await
        .expect("the read must not block on the missing login")
        .expect_err("an unreadable staged login withholds the answer");
        assert!(refused.contains("withheld"), "{refused}");
        assert!(!refused.contains("old-token"), "{refused}");
        let _ = manager
            .stop(owner, &reply.session, Cursors::default())
            .await;
    }

    /// A command's exit drops its secret files, but the bridge sources stay
    /// with the session record so a read of buffered output can still verify
    /// a refreshed login. The record's removal releases them.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_exited_session_keeps_its_bridge_sources_until_its_record_is_removed() {
        use std::collections::BTreeSet;

        use neha::surface::CliBridge;

        use super::super::ReadIsolation;

        let home = tempfile::tempdir().expect("a temporary home");
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        std::fs::write(
            &login,
            r#"{"tokens":{"access_token":"exit-token-0123456789"}}"#,
        )
        .unwrap();
        let (_directory, runtime) = workspace();
        let runtime = runtime
            .with_read_isolation(ReadIsolation::for_home(home.path()))
            .with_cli_bridges(BTreeSet::from([CliBridge::Codex]));
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf '%s\\n%s\\n' \"$NEHA_SECRET\" \"$CODEX_HOME\"; true",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[("NEHA_SECRET".to_owned(), "delivered-secret".to_owned())],
                },
            )
            .await
            .expect("the session starts");
        let mut lines = reply.stdout.text.lines();
        let secret = std::path::PathBuf::from(lines.next().expect("the secret path is named"));
        let staged = std::path::PathBuf::from(lines.next().expect("the staged directory is named"));
        // Wait for the natural exit and its sweep: it drops the command's
        // guards, so the Vault secret file is gone while the bridge source
        // remains. Every read answer after a full wait reports the exit.
        let mut after_exit = reply;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !after_exit.exited {
            after_exit = manager
                .read(
                    owner,
                    &after_exit.session,
                    Cursors {
                        stdout: after_exit.stdout.next_cursor,
                        stderr: after_exit.stderr.next_cursor,
                    },
                    Duration::from_secs(2),
                )
                .await
                .expect("a read after exit still verifies the login");
            assert!(
                tokio::time::Instant::now() < deadline,
                "the short command never reported its exit"
            );
        }
        assert!(
            after_exit.exited,
            "the read answer reports the natural exit"
        );
        let listed = manager.list(owner).await.sessions;
        assert!(
            listed.iter().all(|info| info.exited),
            "the manager records the exited session: {listed:?}"
        );
        assert!(
            !secret.exists(),
            "the command's exit removes its Vault secret file"
        );
        assert!(staged.is_dir(), "the exit removed the staged bridge source");
        let stopped = manager
            .stop(
                owner,
                &after_exit.session,
                Cursors {
                    stdout: after_exit.stdout.next_cursor,
                    stderr: after_exit.stderr.next_cursor,
                },
            )
            .await
            .expect("stopping the exited session succeeds");
        assert!(stopped.exited, "the stopped session already ended");
        assert!(
            manager.list(owner).await.sessions.is_empty(),
            "the session record is removed"
        );
        assert!(
            !staged.exists(),
            "removing the session record releases the staged copy"
        );
    }

    /// A token that was current during one refresh and replaced before the
    /// next must still be scrubbed when the command prints it later. The set
    /// accumulates each value a staged file ever showed.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_session_keeps_every_refreshed_credential_it_saw() {
        use std::collections::BTreeSet;

        use neha::surface::CliBridge;

        use super::super::ReadIsolation;

        let home = tempfile::tempdir().expect("a temporary home");
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        std::fs::write(
            &login,
            r#"{"tokens":{"access_token":"first-token-0123456789"}}"#,
        )
        .unwrap();
        let (_directory, runtime) = workspace();
        let runtime = runtime
            .with_read_isolation(ReadIsolation::for_home(home.path()))
            .with_cli_bridges(BTreeSet::from([CliBridge::Codex]));
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf '%s\\n' \"$CODEX_HOME\"; printf 'ready\\n'; sleep 1; cat \"$HOME/second.txt\"; printf '\\n'; sleep 1; cat \"$HOME/third.txt\"",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let staged = reply
            .stdout
            .text
            .lines()
            .next()
            .expect("the staged directory is named")
            .to_owned();
        std::fs::write(
            runtime.workspace().join("second.txt"),
            "second-token-0123456789",
        )
        .unwrap();
        std::fs::write(
            runtime.workspace().join("third.txt"),
            "third-token-0123456789",
        )
        .unwrap();
        let staged_login = std::path::Path::new(&staged).join("auth.json");
        let write_token = |token: &str| {
            std::fs::set_permissions(
                &staged_login,
                std::os::unix::fs::PermissionsExt::from_mode(0o600),
            )
            .unwrap();
            std::fs::write(
                &staged_login,
                format!(r#"{{"tokens":{{"access_token":"{token}"}}}}"#),
            )
            .unwrap();
        };
        // The first refresh sees the second token, the second refresh the
        // third; neither value has been printed before the reads.
        write_token("second-token-0123456789");
        let first = manager
            .read(
                owner,
                &reply.session,
                Cursors {
                    stdout: reply.stdout.next_cursor,
                    stderr: 0,
                },
                Duration::ZERO,
            )
            .await
            .expect("the first refresh answers");
        write_token("third-token-0123456789");
        let second = manager
            .read(
                owner,
                &reply.session,
                Cursors {
                    stdout: first.stdout.next_cursor,
                    stderr: 0,
                },
                Duration::ZERO,
            )
            .await
            .expect("the second refresh answers");
        let shown = manager
            .read(
                owner,
                &reply.session,
                Cursors {
                    stdout: second.stdout.next_cursor,
                    stderr: 0,
                },
                Duration::from_secs(3),
            )
            .await
            .expect("the printed tokens are answered");
        let text = format!("{}{}", reply.stdout.text, shown.stdout.text);
        assert!(!text.contains("first-token-0123456789"), "{text}");
        assert!(
            !text.contains("second-token-0123456789"),
            "a token replaced before the next refresh leaked: {text}"
        );
        assert!(
            !text.contains("third-token-0123456789"),
            "the current token leaked: {text}"
        );
        assert!(text.contains(super::super::cli_bridge::REDACTED), "{text}");
        let _ = manager
            .stop(
                owner,
                &reply.session,
                Cursors {
                    stdout: shown.stdout.next_cursor,
                    stderr: 0,
                },
            )
            .await;
    }

    /// A staged login replaced by a FIFO must fail closed instead of blocking
    /// the read (and the session's state lock) forever.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_session_whose_staged_login_becomes_a_fifo_does_not_block() {
        use std::collections::BTreeSet;

        use neha::surface::CliBridge;

        use super::super::ReadIsolation;

        let home = tempfile::tempdir().expect("a temporary home");
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        std::fs::write(
            &login,
            r#"{"tokens":{"access_token":"old-token-0123456789"}}"#,
        )
        .unwrap();
        let (_directory, runtime) = workspace();
        let runtime = runtime
            .with_read_isolation(ReadIsolation::for_home(home.path()))
            .with_cli_bridges(BTreeSet::from([CliBridge::Codex]));
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf '%s\\n' \"$CODEX_HOME\"; printf 'ready\\n'; sleep 1",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let staged = reply.stdout.text.lines().next().unwrap().to_owned();
        let staged_login = std::path::Path::new(&staged).join("auth.json");
        std::fs::remove_file(&staged_login).unwrap();
        let path = std::ffi::CString::new(staged_login.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `mkfifo` creates the named pipe at the path that was just
        // removed; the pointer is a valid NUL-terminated path string.
        let created = unsafe { libc::mkfifo(path.as_ptr(), 0o600) };
        assert_eq!(
            created,
            0,
            "mkfifo failed: {}",
            std::io::Error::last_os_error()
        );
        let refused = tokio::time::timeout(
            Duration::from_secs(5),
            manager.read(
                owner,
                &reply.session,
                Cursors {
                    stdout: reply.stdout.next_cursor,
                    stderr: 0,
                },
                Duration::from_secs(3),
            ),
        )
        .await
        .expect("the FIFO open must not block")
        .expect_err("a FIFO is refused");
        assert!(refused.contains("withheld"), "{refused}");
        let _ = manager
            .stop(owner, &reply.session, Cursors::default())
            .await;
    }

    /// A start waits `wait_ms` before it answers, and that window can itself
    /// replace the staged login. The refresh must happen after the wait, so a
    /// token printed during it is in the start answer's redaction set.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_refreshes_after_its_wait_window() {
        use std::collections::BTreeSet;

        use neha::surface::CliBridge;

        use super::super::ReadIsolation;

        let home = tempfile::tempdir().expect("a temporary home");
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        std::fs::write(
            &login,
            r#"{"tokens":{"access_token":"old-token-0123456789"}}"#,
        )
        .unwrap();
        let (_directory, runtime) = workspace();
        let runtime = runtime
            .with_read_isolation(ReadIsolation::for_home(home.path()))
            .with_cli_bridges(BTreeSet::from([CliBridge::Codex]));
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "sleep 0.2; chmod 600 \"$CODEX_HOME/auth.json\"; \
                              printf '{\"tokens\":{\"access_token\":\"waited-token-0123456789\"}}' > \"$CODEX_HOME/auth.json\"; \
                              sleep 0.2; cat \"$CODEX_HOME/auth.json\"",
                    pty: false,
                    wait: Duration::from_secs(2),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let text = &reply.stdout.text;
        assert!(
            !text.contains("waited-token-0123456789"),
            "a token refreshed during the start's wait reached the Model: {text}"
        );
        assert!(
            text.contains(super::super::cli_bridge::REDACTED),
            "the start answer names the redaction: {text}"
        );
        let _ = manager
            .stop(owner, &reply.session, Cursors::default())
            .await;
    }

    /// Two concurrent readers of one session are serialized: the same boundary
    /// may be retried, and the next boundary read after it still succeeds.
    #[tokio::test]
    async fn concurrent_reads_of_one_session_keep_their_protocol_state() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf 'hello'; sleep 1",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let cursor = Cursors {
            stdout: started.stdout.next_cursor,
            stderr: 0,
        };
        let (left, right) = tokio::join!(
            manager.read(owner, &started.session, cursor, Duration::ZERO),
            manager.read(owner, &started.session, cursor, Duration::ZERO),
        );
        let left = left.expect("the first same-cursor read answers");
        let right = right.expect("the second same-cursor read answers");
        // Both answers name the same boundary; a following read from it is
        // still legal rather than permanently refused.
        let next = left.stdout.next_cursor.max(right.stdout.next_cursor);
        manager
            .read(
                owner,
                &started.session,
                Cursors {
                    stdout: next,
                    stderr: 0,
                },
                Duration::from_secs(1),
            )
            .await
            .expect("the answered boundary remains readable");
        let _ = manager
            .stop(
                owner,
                &started.session,
                Cursors {
                    stdout: next,
                    stderr: 0,
                },
            )
            .await;
    }

    /// A retry of the boundary the previous request named and the next read
    /// may run concurrently; serialization keeps both legal.
    #[tokio::test]
    async fn a_retry_and_the_next_read_keep_their_boundaries() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf 'hello'; sleep 1",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let first = manager
            .read(
                owner,
                &started.session,
                Cursors {
                    stdout: started.stdout.next_cursor,
                    stderr: 0,
                },
                Duration::ZERO,
            )
            .await
            .expect("the first read answers");
        let retry = Cursors {
            stdout: started.stdout.next_cursor,
            stderr: 0,
        };
        let next = Cursors {
            stdout: first.stdout.next_cursor,
            stderr: 0,
        };
        let (left, right) = tokio::join!(
            manager.read(owner, &started.session, retry, Duration::ZERO),
            manager.read(owner, &started.session, next, Duration::ZERO),
        );
        left.expect("the retried boundary answers");
        let right = right.expect("the next boundary answers");
        manager
            .read(
                owner,
                &started.session,
                Cursors {
                    stdout: right.stdout.next_cursor,
                    stderr: 0,
                },
                Duration::ZERO,
            )
            .await
            .expect("the committed boundary remains readable");
        let _ = manager
            .stop(
                owner,
                &started.session,
                Cursors {
                    stdout: right.stdout.next_cursor,
                    stderr: 0,
                },
            )
            .await;
    }

    /// Two sessions refresh their own staged logins without blocking each
    /// other: the per-session lock and the blocking pool keep them independent.
    #[cfg(unix)]
    #[tokio::test]
    async fn two_sessions_read_concurrently_with_their_own_logins() {
        use std::collections::BTreeSet;

        use neha::surface::CliBridge;

        use super::super::ReadIsolation;

        let home = tempfile::tempdir().expect("a temporary home");
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        std::fs::write(
            &login,
            r#"{"tokens":{"access_token":"shared-token-0123456789"}}"#,
        )
        .unwrap();
        let (_directory, runtime) = workspace();
        let runtime = runtime
            .with_read_isolation(ReadIsolation::for_home(home.path()))
            .with_cli_bridges(BTreeSet::from([CliBridge::Codex]));
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let start = |run: &'static str| {
            manager.start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run,
                    command: "printf 'ready\\n'; cat \"$CODEX_HOME/auth.json\"; sleep 1",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
        };
        let (first, second) = tokio::join!(start("run-1"), start("run-2"));
        let first = first.expect("the first session starts");
        let second = second.expect("the second session starts");
        let first_owner = Owner {
            bot: owner.bot,
            run: "run-1",
        };
        let second_owner = Owner {
            bot: owner.bot,
            run: "run-2",
        };
        let (first_read, second_read) = tokio::join!(
            manager.read(
                first_owner,
                &first.session,
                Cursors {
                    stdout: first.stdout.next_cursor,
                    stderr: 0,
                },
                Duration::from_secs(2),
            ),
            manager.read(
                second_owner,
                &second.session,
                Cursors {
                    stdout: second.stdout.next_cursor,
                    stderr: 0,
                },
                Duration::from_secs(2),
            ),
        );
        let sessions = [
            (
                first_owner,
                first.session.clone(),
                first_read,
                &first.stdout,
            ),
            (
                second_owner,
                second.session.clone(),
                second_read,
                &second.stdout,
            ),
        ];
        for (owner, session, read, started) in sessions {
            let mut read = read.expect("both sessions answer");
            // The start's own answer and every read answer must be token-free.
            // The marker can arrive in a later chunk under load, so poll the
            // session's next boundary a bounded number of times instead of
            // assuming the first read carried it.
            let mut text = format!("{}{}", started.text, read.stdout.text);
            assert!(
                !text.contains("shared-token-0123456789"),
                "the start or first read answer carried the token: {text:?}"
            );
            let mut cursor = read.stdout.next_cursor;
            let mut attempts = 0;
            while !text.contains(super::super::cli_bridge::REDACTED) {
                attempts += 1;
                if attempts > 20 {
                    panic!(
                        "session {session:?} never answered its redacted login; last answer: {text:?}; cursor: {cursor}"
                    );
                }
                let next = manager
                    .read(
                        owner,
                        &session,
                        Cursors {
                            stdout: cursor,
                            stderr: 0,
                        },
                        Duration::from_secs(1),
                    )
                    .await
                    .expect("the session answers while polling");
                assert!(
                    !next.stdout.text.contains("shared-token-0123456789"),
                    "a read answer carried the token: {:?}",
                    next.stdout.text
                );
                text.push_str(&next.stdout.text);
                cursor = next.stdout.next_cursor;
                read = next;
            }
            let stopped = manager
                .stop(
                    owner,
                    &read.session,
                    Cursors {
                        stdout: cursor,
                        stderr: 0,
                    },
                )
                .await
                .expect("the session stops after its login was read");
            assert!(
                !stopped.stdout.text.contains("shared-token-0123456789")
                    && !stopped.stderr.text.contains("shared-token-0123456789"),
                "the stop answer carried the token: {:?}",
                stopped
            );
        }
    }

    /// An interrupt sent after the leader was reaped must not signal a reused
    /// process id. It answers that the session ended, and a live probe process
    /// proves no stray signal path ran.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_interrupt_after_the_session_ended_sends_no_signal() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "true",
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !manager.list(owner).await.sessions[0].exited {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session's command exits"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut probe = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .expect("a probe process starts");
        let probe_pid = probe.id();
        let interrupted = manager
            .write(owner, &reply.session, None, Some(ProcessSignal::Interrupt))
            .await;
        let alive = {
            // SAFETY: the probe is this test's live child.
            (unsafe { libc::kill(probe_pid as i32, 0) }) == 0
        };
        let _ = probe.kill();
        let _ = probe.wait();
        let error = interrupted.expect_err("an ended session refuses the interrupt");
        assert!(error.contains("ended"), "{error}");
        assert!(alive, "the probe process was not signalled");
    }

    /// Windows has no terminal for a managed session: the request falls back
    /// to pipes, the answer says so, and the session still reads what it is
    /// written.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_terminal_request_falls_back_to_pipes_and_says_so() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    // A filter that answers the lines it is given.
                    command: "findstr x",
                    pty: true,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts over pipes");
        assert!(!reply.pty, "the session has no terminal");
        assert!(
            reply
                .note
                .as_deref()
                .is_some_and(|note| note.contains("no terminal")),
            "the answer says the session runs over pipes: {:?}",
            reply.note
        );
        manager
            .write(owner, &reply.session, Some("xenon\n"), None)
            .await
            .expect("the session receives input");
        // The end-of-file ends the filter, so its output is complete.
        manager
            .write(owner, &reply.session, None, Some(ProcessSignal::Eof))
            .await
            .expect("the session receives end-of-file");
        let mut cursors = Cursors::default();
        let mut text = reply.stdout.text.clone();
        for _ in 0..20 {
            let reply = manager
                .read(owner, &reply.session, cursors, Duration::from_secs(5))
                .await
                .expect("the session reads");
            text.push_str(&reply.stdout.text);
            cursors.stdout = reply.stdout.next_cursor;
            if reply.exited {
                break;
            }
        }
        assert!(text.contains("xenon"), "the filter saw the input: {text:?}");
    }

    /// A Windows leader that exits leaves its background child to the
    /// session's Job: the exit closes the Job, and kill-on-close ends the
    /// child. The child names itself first, so its end is observed rather than
    /// assumed.
    #[cfg(windows)]
    #[tokio::test]
    async fn an_ended_windows_session_ends_its_descendants() {
        use base64::Engine as _;

        let (directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let pid_file = directory.path().join("pid");
        // The inner PowerShell starts a background ping and names it. Its
        // encoded form is one plain word, so it reads the same through
        // whichever shell this Computer resolved.
        let script = format!(
            "$p = Start-Process cmd -ArgumentList '/C','ping -n 30 127.0.0.1' -WindowStyle Hidden -PassThru; \
             Set-Content -Path '{}' -Value $p.Id; exit 0",
            pid_file.display()
        );
        let units: Vec<u8> = script
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        let command = format!(
            "powershell -NoProfile -EncodedCommand {}",
            base64::engine::general_purpose::STANDARD.encode(units)
        );
        manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: &command,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !manager.list(owner).await.sessions[0].exited {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session's leader exits at once"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let pid = wait_for_pid(&pid_file).await;
        wait_for_exit(pid).await;
    }

    /// A Windows session's Job is closed when the wait observes the leader's
    /// exit, so kill-on-close ends the descendants the wait cannot see.
    #[cfg(windows)]
    #[tokio::test]
    async fn an_ended_windows_session_closes_its_job() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "exit 0",
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let session = manager
            .session(owner, &reply.session)
            .expect("the session is registered");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !session.exited() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session's command exits"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            session
                .job
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .is_none(),
            "the exit closed the session's job"
        );
    }

    /// An exit releases a session's permission to signal. Its leader has been
    /// reaped, so its process id and the process group named after it can
    /// belong to an unrelated process; a later stop, cancel, or drop must not
    /// signal them.
    #[tokio::test]
    async fn an_ended_session_releases_its_permission_to_signal() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "sleep 0.2",
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let session = manager
            .session(owner, &started.session)
            .expect("the session is in the registry");
        assert!(session.is_armed(), "a live session may signal its tree");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !session.exited() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session's leader exits"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            !session.is_armed(),
            "an ended session sends no signal for a reused process id"
        );
        let stopped = manager
            .stop(owner, &started.session, Cursors::default())
            .await;
        assert!(
            stopped.is_ok(),
            "the stop finds the ended session: {stopped:?}"
        );
    }

    /// A parent that exits at once leaves a background child that no 200 ms
    /// sample ever saw, still in the leader's process group. The group is
    /// ended with the leader, before the leader is reaped, so the child does
    /// not outlive the session.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_session_whose_leader_exits_at_once_ends_its_unobserved_group() {
        let (directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let pid_file = directory.path().join("pid");
        // The parent names the child before it exits, so the test never races
        // a group kill that is already doing its job: the child is in the
        // leader's process group, which is what the end sweeps.
        let command = format!("sleep 30 & echo $! > \"{}\"; exit 0", pid_file.display());
        manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    // The parent exits before a sample can see the child it
                    // leaves behind in its process group.
                    command: &command,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !manager.list(owner).await.sessions[0].exited {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session's leader exits at once"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The child names itself once it has started; the session's end has
        // already killed it by then.
        let pid = wait_for_pid(&pid_file).await;
        wait_for_exit(pid).await;
    }

    /// A signal path that cannot read its leader's identity neither signals
    /// nor gives up: one unreadable answer leaves the session armed, sends
    /// nothing, and the stop that follows still ends the process.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_unreadable_identity_keeps_the_session_armed() {
        let (directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let pid_file = directory.path().join("pid");
        let command = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: &command,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let pid = wait_for_pid(&pid_file).await;
        let session = manager
            .session(owner, &started.session)
            .expect("the session is registered");
        assert!(session.is_armed());
        // The platform fails to answer the next identity query.
        super::super::process::fail_next_identity_queries(1);
        session.kill();
        assert!(
            session.is_armed(),
            "a query that failed is not a process that ended"
        );
        assert!(
            super::process_alive(pid),
            "no signal went to a process the Computer could not vouch for"
        );
        // The next attempt reads the identity and ends the tree.
        let stopped = manager
            .stop(owner, &started.session, Cursors::default())
            .await
            .expect("the session stops");
        assert!(stopped.exited, "the stop ends the process");
        wait_for_exit(pid).await;
    }

    /// A kill the platform could not confirm is not lost. With nobody asking
    /// again, the task that holds the leader retries it on its own, and the
    /// tree ends once the platform answers.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_kill_that_could_not_be_confirmed_is_retried_by_the_supervisor() {
        let (directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let pid_file = directory.path().join("pid");
        let command = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: &command,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let pid = wait_for_pid(&pid_file).await;
        let session = manager
            .session(owner, &started.session)
            .expect("the session is registered");
        // The platform fails the request that asks (`kill`) and the first query
        // the supervising task makes, so the delay before the kill is the
        // retry timer's rather than a query that happened to succeed.
        super::super::process::fail_next_identity_queries(3);
        session.kill();
        assert!(session.is_armed(), "a failed query disarms nothing");
        assert!(super::process_alive(pid), "nothing was signalled");
        // Nobody asks again: the session's own task retries the kill.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !manager.list(owner).await.sessions[0].exited {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the retried kill ends the leader"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        wait_for_exit(pid).await;
    }

    /// A session may only signal a leader it can name. When the platform
    /// cannot read the identity at the spawn, the start is refused and the
    /// child it made is ended through the handle, before it runs any command.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_start_whose_leader_cannot_be_identified_is_refused() {
        let (directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let pid_file = directory.path().join("pid");
        let command = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
        super::super::process::fail_next_identity_queries(1);
        let refused = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: &command,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                },
            )
            .await;
        let error = refused.expect_err("a leader that cannot be named is refused");
        assert!(error.contains("identity"), "{error}");
        assert!(manager.list(owner).await.sessions.is_empty());
        assert_eq!(manager.starts_in_flight(), 0);
        // The start returns only after the leader is reaped and its group is
        // signalled again. The command may have run long enough to name
        // itself; whatever it named is gone.
        tokio::time::sleep(Duration::from_millis(200)).await;
        if let Ok(named) = std::fs::read_to_string(&pid_file)
            && let Ok(pid) = named.trim().parse::<u32>()
        {
            wait_for_exit(pid).await;
        }
    }

    /// A stop whose grace runs out keeps the record of a leader that may
    /// still be running: the record is what lets a later stop, the Run's end,
    /// or the channel's end reach it. The process here is simply one the
    /// platform cannot be asked about for the whole grace.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_stop_that_times_out_keeps_the_record_of_a_live_leader() {
        let (directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let pid_file = directory.path().join("pid");
        let command = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: &command,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let pid = wait_for_pid(&pid_file).await;
        // More unreadable answers than the stop and the supervisor ask for
        // within the grace.
        super::super::process::fail_next_identity_queries(1_000);
        let stopped = manager
            .stop(owner, &started.session, Cursors::default())
            .await
            .expect("the stop answers");
        assert!(!stopped.exited, "no signal reached the leader");
        assert!(super::process_alive(pid));
        assert_eq!(
            manager.list(owner).await.sessions.len(),
            1,
            "a leader that may still be running keeps its record"
        );
        // Once the platform answers again, the next stop ends it and the
        // record goes.
        super::super::process::fail_next_identity_queries(0);
        let stopped = manager
            .stop(owner, &started.session, Cursors::default())
            .await
            .expect("the session stops");
        assert!(stopped.exited, "the stop ends the process");
        assert!(manager.list(owner).await.sessions.is_empty());
        wait_for_exit(pid).await;
    }

    /// A Worker session runs without bubblewrap, so a descendant that moves
    /// to its own process group would outlive the session. The session's
    /// leader is a subreaper wrapper: when the command ends, its exit trap
    /// kills the orphans it adopted, so the leader's exit means the whole
    /// tree ended.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_worker_session_that_exits_ends_its_reparented_tree() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let runtime = LocalRuntime::worker(directory.path()).expect("a worker runtime");
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let pid_file = directory.path().join("child.pid");
        let command = format!(
            "( sh -c 'echo $$ > {}; exec sleep 300' & ); while [ ! -s {} ]; do :; done; echo done",
            pid_file.display(),
            pid_file.display()
        );
        manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: &command,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !manager.list(owner).await.sessions[0].exited {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session's leader exits"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let child: u32 = std::fs::read_to_string(&pid_file)
            .expect("the descendant named itself")
            .trim()
            .parse()
            .expect("a process id");
        let alive = std::path::Path::new(&format!("/proc/{child}")).exists();
        if alive {
            // SAFETY: the pid is the descendant this test started; it is
            // killed so a failure leaves no test process behind.
            unsafe { libc::kill(child as i32, libc::SIGKILL) };
        }
        assert!(
            !alive,
            "the leader's exit ended the reparented descendant {child}"
        );
    }

    /// A multi-byte character that falls on a page boundary of an ended
    /// stream is carried to the next page, not replaced: the two halves of a
    /// secret must still match when the text is joined.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_multibyte_character_across_a_page_boundary_survives_an_ended_stream() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    // 16383 bytes put the three-byte middle character's first
                    // byte at the 16 KiB page boundary.
                    command: "dd if=/dev/zero bs=16383 count=1 2>/dev/null | tr '\\000' a; \
                              printf '\\344\\270\\255\\346\\226\\207'; \
                              dd if=/dev/zero bs=100 count=1 2>/dev/null | tr '\\000' b",
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !manager.list(owner).await.sessions[0].exited {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the process ends within the test's deadline"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut cursors = Cursors::default();
        let mut text = String::new();
        let mut first_page = None;
        let mut reads = 0;
        loop {
            reads += 1;
            assert!(reads < 6, "the pages reach their end");
            let reply = manager
                .read(owner, &started.session, cursors, Duration::ZERO)
                .await
                .expect("the session reads");
            if first_page.is_none() {
                first_page = Some(reply.stdout.clone());
            }
            text.push_str(&reply.stdout.text);
            cursors.stdout = reply.stdout.next_cursor;
            if reply.stdout.at_end {
                break;
            }
        }
        let first = first_page.expect("a first page");
        assert_eq!(
            first.next_cursor, 16_383,
            "the incomplete character stays for the next page: {first:?}"
        );
        assert!(
            !first.at_end,
            "a closed stream with unread bytes is not at its end"
        );
        assert!(
            !first.text.contains('\u{fffd}'),
            "an incomplete character is not replaced mid-stream"
        );
        assert_eq!(
            text,
            format!("{}中文{}", "a".repeat(16_383), "b".repeat(100)),
            "every byte and character reaches the caller unchanged"
        );
    }

    /// The true end of a stream may flush an incomplete sequence, because no
    /// later page can complete it.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_incomplete_sequence_at_the_true_end_is_replaced() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    // The first two bytes of a three-byte character, and then
                    // the process ends.
                    command: "printf '\\344\\270'",
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !manager.list(owner).await.sessions[0].exited {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the process ends within the test's deadline"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let reply = manager
            .read(owner, &started.session, Cursors::default(), Duration::ZERO)
            .await
            .expect("the session reads");
        assert!(reply.stdout.at_end, "the true end reports itself");
        assert_eq!(reply.stdout.text, "\u{fffd}");
        assert_eq!(reply.stdout.next_cursor, 2, "the bytes are not re-read");
    }

    /// A process that ended may still have pages of unread output. Only the
    /// stream's end marker may tell a reader no more output can arrive, so a
    /// process that wrote more than one page keeps answering them after its
    /// exit without pretending each answer is the end.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_ended_process_answers_unread_pages_without_the_end_marker() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "dd if=/dev/zero bs=40960 count=1 2>/dev/null | tr '\\000' a",
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        // Read only after the exit is recorded: the daemon then holds every
        // byte the process wrote, and no later byte can arrive.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !manager.list(owner).await.sessions[0].exited {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the process ends within the test's deadline"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut cursors = Cursors::default();
        let mut text = String::new();
        let mut reads = 0;
        let mut ended_before_end = false;
        loop {
            reads += 1;
            assert!(reads < 6, "the pages reach their end");
            let reply = manager
                .read(owner, &started.session, cursors, Duration::ZERO)
                .await
                .expect("the session reads");
            assert!(reply.exited, "the process already ended");
            ended_before_end |= reply.exited && !reply.stdout.at_end;
            text.push_str(&reply.stdout.text);
            cursors.stdout = reply.stdout.next_cursor;
            if reply.stdout.at_end {
                break;
            }
        }
        assert!(ended_before_end, "an ended process still owes output");
        assert_eq!(reads, 3, "three 16 KiB pages: two full, one partial");
        assert_eq!(text.len(), 40960, "every byte reaches the caller");
        assert!(
            text.bytes().all(|byte| byte == b'a'),
            "no page is duplicated or reordered"
        );
    }

    /// An invalid byte stops its page there: the bytes after it wait for the
    /// next page, so that page is not the stream's end even though the
    /// process already ended and the page took in every remaining byte.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_invalid_byte_does_not_mark_its_page_as_the_end() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    // `x`, one byte that is no character, then `y`.
                    command: "printf 'x\\377y'",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !manager.list(owner).await.sessions[0].exited {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the process ends within the test's deadline"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut cursors = Cursors::default();
        let mut pages = Vec::new();
        loop {
            assert!(pages.len() < 4, "the pages reach their end");
            let reply = manager
                .read(owner, &started.session, cursors, Duration::ZERO)
                .await
                .expect("the session reads");
            cursors.stdout = reply.stdout.next_cursor;
            let ended = reply.stdout.at_end;
            pages.push(reply.stdout);
            if ended {
                break;
            }
        }
        assert_eq!(pages[0].text, "x\u{fffd}", "the invalid byte is replaced");
        assert_eq!(pages[0].next_cursor, 2, "`y` stays for the next page");
        assert!(
            !pages[0].at_end,
            "a page that stopped before the last byte is not the end"
        );
        assert_eq!(pages[1].text, "y");
        assert_eq!(pages[1].next_cursor, 3);
        assert!(
            pages[1].at_end,
            "the page that reaches the last byte is the end"
        );
    }

    /// A cursor past the stream's end names no byte this session produced; it
    /// is refused instead of underflowing the retained slice.
    #[tokio::test]
    async fn a_cursor_beyond_the_stream_is_refused() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf hi",
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the session starts");
        let refused = manager
            .read(
                owner,
                &started.session,
                Cursors {
                    stdout: 1_000,
                    stderr: 0,
                },
                Duration::ZERO,
            )
            .await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.contains("cursor")),
            "a cursor past the end is refused: {refused:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_terminal_session_reads_input_and_stops_on_interrupt() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "read line; echo got:$line; sleep 30",
                    pty: true,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the terminal session starts");
        assert!(reply.pty, "the session really runs on a terminal");
        manager
            .write(owner, &reply.session, Some("hello\n"), None)
            .await
            .expect("the session receives input");

        let mut cursors = Cursors {
            stdout: reply.stdout.next_cursor,
            stderr: reply.stderr.next_cursor,
        };
        let mut text = reply.stdout.text.clone();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !text.contains("got:hello") && std::time::Instant::now() < deadline {
            let reply = manager
                .read(owner, &reply.session, cursors, Duration::from_secs(5))
                .await
                .expect("the session reads");
            text.push_str(&reply.stdout.text);
            text.push_str(&reply.stderr.text);
            cursors.stdout = reply.stdout.next_cursor;
            cursors.stderr = reply.stderr.next_cursor;
        }
        assert!(
            text.contains("got:hello"),
            "the terminal echoes the input: {text:?}"
        );
        // Let the shell reach the command the interrupt is meant to stop.
        tokio::time::sleep(Duration::from_millis(200)).await;
        manager
            .write(owner, &reply.session, None, Some(ProcessSignal::Interrupt))
            .await
            .expect("the interrupt reaches the session");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut exited = false;
        while std::time::Instant::now() < deadline {
            let reply = manager
                .read(owner, &reply.session, cursors, Duration::from_secs(5))
                .await
                .expect("the session reads");
            cursors.stdout = reply.stdout.next_cursor;
            cursors.stderr = reply.stderr.next_cursor;
            if reply.exited {
                exited = true;
                break;
            }
        }
        assert!(exited, "the interrupt ends the session");
        let _ = manager.stop(owner, &reply.session, cursors).await;
    }

    #[test]
    fn a_replacement_character_maps_to_the_raw_bytes_it_consumed() {
        // `x`, one invalid byte, then `y`: the page decodes to `x`, one
        // replacement character, and the read cursor stops after two bytes.
        let bytes = b"x\xffy";
        let (decoded, consumed) = super::decode(bytes, true);
        assert_eq!(decoded, "x\u{fffd}");
        assert_eq!(consumed, 2);
        assert_eq!(super::raw_prefix_len(bytes, 0), 0);
        assert_eq!(super::raw_prefix_len(bytes, 1), 1);
        // A caller that answers the replacement character covers both bytes.
        assert_eq!(super::raw_prefix_len(bytes, decoded.len()), 2);
        // An incomplete sequence at a non-final read answers nothing.
        let incomplete = b"\xe4\xb8";
        assert_eq!(super::decode(incomplete, false).0, "");
        assert_eq!(super::raw_prefix_len(incomplete, 0), 0);
    }

    #[test]
    fn ring_eviction_never_leaks_the_trailing_suffix_of_a_bridged_token() {
        let token = "oauth-bridged-secret-token-9876543210";
        let redactor = super::super::cli_bridge::Redactor::new(vec![token.to_owned()]);
        let mut ring = super::Ring::default();
        ring.push(token.as_bytes());
        // Push `524_288 - L + 1` filler bytes so the first byte of `token` is
        // evicted and its trailing `L - 1` bytes sit at `retained_start`.
        let filler_len = super::STREAM_BUFFER_BYTES - token.len() + 1;
        ring.push(&vec![b'x'; filler_len]);
        assert_eq!(ring.retained_start(), 1);

        // Normal read from cursor 0 must drop the `L - 1` suffix as lost.
        let first = super::chunk(&ring, 0, super::MAX_READ_BYTES, true, &redactor).unwrap();
        let suffix = &token[1..];
        assert!(
            !first.text.contains(suffix) && !first.text.contains("bridged-secret"),
            "evicted token suffix leaked: {:?}",
            &first.text[..first.text.len().min(64)]
        );
        assert_eq!(first.lost_bytes, token.len() as u64);
        assert!(first.text.bytes().all(|byte| byte == b'x'));
        assert_eq!(
            first.next_cursor,
            first.lost_bytes + first.text.len() as u64
        );

        // Even when the stream's remaining budget is 0 (e.g. stdout exhausted
        // the 16 KiB reply budget), the cursor still advances past the `L - 1`
        // suffix so the next read cannot emit it with `lost == 0`.
        let zero_budget = super::chunk(&ring, 0, 0, true, &redactor).unwrap();
        assert_eq!(zero_budget.text, "");
        assert_eq!(zero_budget.lost_bytes, token.len() as u64);
        assert_eq!(zero_budget.next_cursor, token.len() as u64);
        let after_zero = super::chunk(
            &ring,
            zero_budget.next_cursor,
            super::MAX_READ_BYTES,
            true,
            &redactor,
        )
        .unwrap();
        assert!(
            !after_zero.text.contains(suffix) && !after_zero.text.contains("bridged-secret"),
            "token suffix leaked after zero-budget eviction read"
        );
        assert!(after_zero.text.bytes().all(|byte| byte == b'x'));

        // A token whose first and last bytes match (`a...a`) sitting intact at
        // `retained_start` must not be sliced open by a 1-byte leading cut.
        let same_ends = "a-same-end-secret-a";
        let same_redactor = super::super::cli_bridge::Redactor::new(vec![same_ends.to_owned()]);
        let mut ring2 = super::Ring::default();
        ring2.push(b"z");
        ring2.push(same_ends.as_bytes());
        ring2.push(&vec![b'x'; super::STREAM_BUFFER_BYTES - same_ends.len()]);
        let chunk2 = super::chunk(&ring2, 0, super::MAX_READ_BYTES, true, &same_redactor).unwrap();
        assert!(
            !chunk2.text.contains("-same-end-secret-"),
            "same-end token leaked remainder after leading trim"
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_stop_wakes_a_blocked_long_wait_read_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = LocalRuntime::managed(dir.path().to_path_buf()).unwrap();
        let manager = std::sync::Arc::new(ProcessManager::new());
        let owner = Owner {
            bot: "bot-stop-wake",
            run: "run-stop-wake",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "exec sleep 30",
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("session starts");
        let cursors = Cursors {
            stdout: started.stdout.next_cursor,
            stderr: started.stderr.next_cursor,
        };
        let read_manager = std::sync::Arc::clone(&manager);
        let read_session = started.session.clone();
        let reader = tokio::spawn(async move {
            read_manager
                .read(
                    Owner {
                        bot: "bot-stop-wake",
                        run: "run-stop-wake",
                    },
                    &read_session,
                    cursors,
                    Duration::from_secs(30),
                )
                .await
        });
        // Give the reader a moment to acquire `read_lock` and enter `wait_for_output`.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let begin = std::time::Instant::now();
        let stopped = tokio::time::timeout(
            Duration::from_secs(5),
            manager.stop(owner, &started.session, cursors),
        )
        .await
        .expect("stop must not block behind a 30s read wait")
        .expect("stop succeeds");
        let read_reply = tokio::time::timeout(Duration::from_secs(5), reader)
            .await
            .expect("blocked read wakes promptly")
            .expect("reader task finishes")
            .expect("read succeeds");
        assert!(stopped.exited);
        assert!(read_reply.exited);
        assert!(
            begin.elapsed() < Duration::from_secs(5),
            "stop waited {:?}",
            begin.elapsed()
        );
    }
}
