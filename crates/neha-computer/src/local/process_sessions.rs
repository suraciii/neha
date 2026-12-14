//! Managed process and terminal sessions on one Computer.
//!
//! A session outlives the frame that started it: it keeps running while the
//! Space reads its output by cursor, writes its input, or does something else
//! on the same machine. The manager owns every session the channel started, so
//! the end of the channel ends them (Law 7), and each session's output lives in
//! a bounded ring a read can resume from at any time.
//!
//! Process frames do not go through the serial action queue: a wait of up to
//! five minutes for output or exit must not hold a `shell` or a file read behind it.
//! The daemon channel spawns one task per process frame beside its reader,
//! exactly as it does for a screen.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::Notify;

use crate::channel::{ProcessReadView, ProcessSignal, SyncedProcessSession, WatchReason};

use super::LocalRuntime;
use super::process::{BoxedRead, Identity};

/// How many sessions one Bot may keep on one Computer.
pub const MAX_SESSIONS_PER_BOT: usize = 8;
/// How many background sessions one Bot may keep at once.
///
/// Two of the Bot's slots always stay free for a Run's temporary sessions: a
/// shared Bot must not let one member's long-lived programs starve the owner's
/// own commands.
pub const MAX_BACKGROUND_PER_BOT: usize = 6;
/// How many background sessions one owner keeps for one Bot.
///
/// A second, tighter bound: one conversation cannot take every background
/// slot the Bot has, so another member of the same shared Bot still has room.
pub const MAX_BACKGROUND_PER_OWNER_PER_BOT: usize = 4;
/// How long an exited background session is kept so its wake can be read.
///
/// The record is reclaimed after this even if its output was never read: the
/// wake names the session, and the Space keeps its own copy of the tail.
pub const EXITED_BACKGROUND_RETENTION: Duration = Duration::from_secs(30 * 60);
/// The longest a Hosted Computer's background session may run.
pub const HOSTED_BACKGROUND_MAX_TTL: Duration = Duration::from_secs(2 * 60 * 60);
/// How long a Hosted Computer's background session may sit with no watch and
/// no output before it ends.
///
/// A forgotten `npm run dev` would otherwise keep a billed Worker awake
/// forever.
pub const HOSTED_BACKGROUND_UNWATCHED_IDLE_TTL: Duration = Duration::from_secs(30 * 60);
/// The shortest silence a one-shot watch accepts, in seconds.
pub const MIN_WATCH_IDLE_SECS: u32 = 5;
/// The longest silence a one-shot watch accepts, in seconds.
pub const MAX_WATCH_IDLE_SECS: u32 = 300;
/// The default longest a one-shot watch may stay armed, in seconds.
pub const DEFAULT_WATCH_MAX_SECS: u32 = 600;
/// The shortest upper bound a one-shot watch accepts, in seconds.
pub const MIN_WATCH_MAX_SECS: u32 = 10;
/// The longest upper bound a one-shot watch accepts, in seconds.
pub const MAX_WATCH_MAX_SECS: u32 = 1_800;
/// The longest one start may wait for initial output.
pub const MAX_START_WAIT: Duration = Duration::from_secs(30);
/// The longest one read may wait for output or exit.
pub const MAX_WAIT: Duration = Duration::from_secs(300);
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
/// How many exited-session notices a Computer keeps while no channel reads
/// them.
const MAX_OFFLINE_EVENTS: usize = 64;
/// The longest one terminal cell contributes to a screen snapshot.
///
/// A cell can hold a base character plus unlimited combining marks; without a
/// bound a malicious program could make one cell allocate megabytes.
const MAX_CELL_BYTES: usize = 32;
/// How often a watch re-renders the terminal to notice a substantive change.
///
/// A redraw is far more expensive than noticing that bytes arrived, so a
/// screen is rendered at most this often. The watch still fires at exactly
/// `idle_after` after the last check that saw a change.
const WATCH_MARKER_INTERVAL: Duration = Duration::from_millis(100);
/// The label length a background session keeps, in characters.
const MAX_LABEL_CHARS: usize = 64;
/// The terminal grid a managed terminal session runs on, shared with
/// [`super::pty`].
pub(crate) const TERMINAL_ROWS: u16 = 40;
/// The terminal width a managed terminal session runs on, shared with
/// [`super::pty`].
pub(crate) const TERMINAL_COLUMNS: u16 = 120;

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

/// Which sessions one start reserves or one request names.
///
/// A Run-bound session ends with its Run and the channel that served it; a
/// background session belongs to an `owner_key` the Space derives and outlives
/// both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionScope<'a> {
    /// A session that lives exactly as long as the Run that started it.
    Run(&'a str),
    /// A session that outlives its Run, reachable only by this owner key.
    Background(&'a str),
}

/// The identity one request presents for a session.
///
/// [`Owner`] alone names a Run-bound session. A background session is reachable
/// only through its owner key, so the two identities never address each other's
/// sessions even when the same Bot holds both.
#[derive(Clone, Copy, Debug)]
pub enum SessionOwner<'a> {
    /// A Run-bound session, exactly as before background sessions existed.
    Run(Owner<'a>),
    /// A background session, reachable only by the Bot and the owner key.
    Background {
        /// The Bot whose folder and access the session uses.
        bot: &'a str,
        /// The deterministic ownership key the session belongs to.
        owner_key: &'a str,
    },
}

impl<'a> From<Owner<'a>> for SessionOwner<'a> {
    fn from(owner: Owner<'a>) -> Self {
        Self::Run(owner)
    }
}

impl SessionOwner<'_> {
    /// The Bot this identity names.
    fn bot(&self) -> &str {
        match self {
            Self::Run(owner) => owner.bot,
            Self::Background { bot, .. } => bot,
        }
    }

    /// The background owner key, when this identity names one.
    fn owner_key(&self) -> Option<&str> {
        match self {
            Self::Run(_) => None,
            Self::Background { owner_key, .. } => Some(*owner_key),
        }
    }

    /// The Run, when this identity names a Run-bound session.
    fn run(&self) -> Option<&str> {
        match self {
            Self::Run(owner) => Some(owner.run),
            Self::Background { .. } => None,
        }
    }
}

/// A one-shot silence watch as a start asks for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchRequest {
    /// How long the session must stay silent after a change before the watch
    /// fires.
    pub idle: Duration,
    /// The longest the watch may stay armed, even if the session never
    /// settles.
    pub max_wait: Duration,
}

impl WatchRequest {
    /// Builds a watch from the tool's second-valued fields.
    ///
    /// The bounds live here as well as in the loop's schema, so a caller that
    /// reaches the Computer directly cannot widen what the tool documents.
    #[must_use]
    pub fn from_secs(idle_secs: u32, max_secs: Option<u32>) -> Self {
        let clamp = |secs: u32, min: u32, max: u32| u64::from(secs.clamp(min, max));
        Self {
            idle: Duration::from_secs(clamp(idle_secs, MIN_WATCH_IDLE_SECS, MAX_WATCH_IDLE_SECS)),
            max_wait: Duration::from_secs(clamp(
                max_secs.unwrap_or(DEFAULT_WATCH_MAX_SECS),
                MIN_WATCH_MAX_SECS,
                MAX_WATCH_MAX_SECS,
            )),
        }
    }
}

/// How one read or write changes a session's watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchUpdate {
    /// Spend the armed watch: no event is sent for it.
    Disarm,
    /// Arm a new one-shot watch that waits this long after a substantive
    /// change.
    ///
    /// The session's upper bound is the one its start configured, or the
    /// default.
    Arm(Duration),
}

impl WatchUpdate {
    /// Decodes one read's or write's optional watch change.
    ///
    /// Zero spends the armed watch; a positive value arms a new one inside the
    /// tool's documented window.
    #[must_use]
    pub fn from_secs(secs: u32) -> Self {
        if secs == 0 {
            Self::Disarm
        } else {
            Self::Arm(Duration::from_secs(u64::from(
                secs.clamp(MIN_WATCH_IDLE_SECS, MAX_WATCH_IDLE_SECS),
            )))
        }
    }
}

/// One terminal screen as a read renders it.
///
/// The content is the screen's text as logical lines: soft-wrapped rows are
/// joined, trailing blanks are trimmed per hard line, and the whole answer is
/// bounded like a stream read. `hash` covers only that text, so a cursor blink
/// or a window title cannot make an idle terminal look busy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessScreen {
    /// The screen's width in cells.
    pub columns: u16,
    /// The screen's height in rows.
    pub rows: u16,
    /// The zero-based row the cursor sits on.
    pub cursor_row: u16,
    /// The zero-based column the cursor sits on.
    pub cursor_col: u16,
    /// The rendered logical lines, at most [`MAX_READ_BYTES`].
    pub content: String,
    /// A hash of `content` alone.
    pub hash: u64,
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
    /// Optional working directory for this session, resolved within authorized roots.
    pub cwd: Option<&'a str>,
    /// Whether the session gets a terminal instead of pipes.
    pub pty: bool,
    /// How long the answer waits for the first output.
    pub wait: Duration,
    /// Environment entries this session's command sees.
    pub env: &'a [(String, String)],
    /// File credentials this session's command reads.
    pub secret_files: &'a [(String, String)],
    /// Whether this session outlives its Run and the channel that started it.
    pub background: bool,
    /// The deterministic ownership key a background session belongs to.
    pub owner_key: Option<&'a str>,
    /// A short human-readable label the Space's UI shows.
    pub label: Option<&'a str>,
    /// Whether the Space is woken when this background session exits.
    pub notify_on_exit: bool,
    /// A one-shot silence watch to arm as the session starts.
    pub watch: Option<WatchRequest>,
    /// The longest this background session may run, for a Hosted Computer.
    pub max_ttl: Option<Duration>,
    /// How long this background session may sit unwatched with no output
    /// before the Computer ends it, for a Hosted Computer.
    pub unwatched_idle_ttl: Option<Duration>,
}

/// One session whose process ended, as a channel reports it to the Space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEnded {
    /// The Bot whose session ended.
    pub bot: String,
    /// The Run that started the session.
    pub run: String,
    /// The session that ended.
    pub session: String,
    /// The owner of a background session; absent for a Run-bound one.
    pub owner_key: Option<String>,
    /// The exit code, when the process exited normally.
    pub exit_code: Option<i32>,
    /// The name of the signal that ended the process, if one did.
    pub signal: Option<String>,
    /// Why the Computer ended the session, when it was not the process
    /// itself.
    pub stop_reason: Option<String>,
    /// The session's last output, for the Space to scrub.
    pub snapshot: Option<String>,
}

/// One armed watch that fired.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchFired {
    /// The Bot whose session the watch belongs to.
    pub bot: String,
    /// The owner of the background session.
    pub owner_key: String,
    /// The session that went quiet.
    pub session: String,
    /// The watch's generation, so a late duplicate is ignored.
    pub watch_id: u64,
    /// Whether the session went quiet or the watch ran out of time.
    pub reason: WatchReason,
    /// The session's current output, for the Space to scrub.
    pub snapshot: String,
}

/// One event a Computer publishes about a session.
///
/// The events outlive one channel: while no Space reads them they wait in a
/// small offline queue and are flushed after the next reconnect's
/// [`SyncedProcessSession`] list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    /// A session's process ended.
    Ended(SessionEnded),
    /// A one-shot silence watch fired.
    WatchFired(WatchFired),
}

impl SessionEvent {
    /// Whether this is a watch event, which offline retention may drop first.
    fn is_watch(&self) -> bool {
        matches!(self, Self::WatchFired(_))
    }

    /// Whether this event belongs to a background session.
    ///
    /// Only a background session outlives the channel that started it, so only
    /// its events are worth keeping for the next channel. A Run-bound session
    /// ends with its Run and the channel: a Space that reconnects has already
    /// given up on it, and its notice would crowd out a real wake.
    fn is_background(&self) -> bool {
        match self {
            Self::Ended(ended) => ended.owner_key.is_some(),
            Self::WatchFired(_) => true,
        }
    }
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
    /// The rendered terminal screen, when this answer is a screen read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<ProcessScreen>,
    /// How many bytes a write delivered.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub written: usize,
    /// A platform note the tool result reads, such as a pipe fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The generation of the silence watch this answer armed, when it armed
    /// one. The Space records it, so a late fired frame for an older watch
    /// cannot disarm a newer one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_id: Option<u64>,
}

/// One session as a listing describes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessInfo {
    /// The session id.
    pub session: String,
    /// The command line the session runs.
    pub command: String,
    /// A short human-readable label a background session carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Whether this session outlives its Run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    /// The owner key of a background session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_key: Option<String>,
    /// Whether the session runs on a terminal.
    pub pty: bool,
    /// Whether a one-shot watch is armed on this session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watch_armed: bool,
    /// Whether the Space is woken when this background session exits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notify_on_exit: bool,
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
        /// Optional working directory, resolved within authorized roots.
        cwd: Option<String>,
        /// Whether the session gets a terminal.
        pty: bool,
        /// How long the answer waits for the first output, in milliseconds.
        wait_ms: u64,
        /// Whether this session outlives its Run.
        background: bool,
        /// The display label a background session carries.
        label: Option<String>,
        /// Whether the Space is woken when this background session exits.
        notify_on_exit: bool,
        /// Arm a one-shot silence watch for this many seconds; zero is none.
        watch_idle_secs: Option<u32>,
        /// The longest that watch may stay armed, in seconds.
        watch_max_secs: Option<u32>,
    },
    /// Reads a session's output by cursor.
    Read {
        /// The session to read.
        session: String,
        /// The first stdout byte the caller has not seen.
        stdout_cursor: u64,
        /// The first stderr byte the caller has not seen.
        stderr_cursor: u64,
        /// How long the answer may wait for output or exit, in milliseconds.
        wait_ms: u64,
        /// Whether to wait until the process exits (or `wait_ms` expires).
        wait_for_exit: bool,
        /// Whether to answer the raw streams or the rendered screen.
        view: ProcessReadView,
        /// Rearm or spend a one-shot silence watch; zero disarms it.
        watch_idle_secs: Option<u32>,
    },
    /// Writes text, or one signal, into a session.
    Write {
        /// The session to write to.
        session: String,
        /// The text to deliver, when this write delivers text.
        input: Option<String>,
        /// The signal to deliver, when this write delivers one.
        signal: Option<ProcessSignal>,
        /// Rearm or spend a one-shot silence watch; zero disarms it.
        watch_idle_secs: Option<u32>,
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

    /// Returns at most the last `budget` bytes this ring holds.
    ///
    /// A snapshot must not re-answer the whole stream: the newest bytes are
    /// what a wake is about.
    fn tail(&self, budget: usize) -> Vec<u8> {
        let skip = self.bytes.len().saturating_sub(budget);
        self.bytes.iter().skip(skip).copied().collect()
    }

    /// Returns at most the last `budget` bytes as one snapshot chunk.
    ///
    /// The cursor names the first byte this answer shows and the lost count is
    /// everything before it: a person watching the tail is told how much older
    /// output the window no longer has, not just what the ring evicted.
    fn tail_chunk(&self, budget: usize, closed: bool) -> Chunk {
        let bytes = self.tail(budget);
        let start = self.total - bytes.len() as u64;
        Chunk {
            cursor: start,
            next_cursor: self.total,
            text: decode_tail_lossy(&bytes),
            lost_bytes: start,
            at_end: closed,
        }
    }
}

/// The byte budget one snapshot gives each stream that has output.
///
/// Both streams must survive a snapshot: a program that printed a line to
/// stdout and failed on stderr would otherwise lose its error entirely. When
/// both wrote, the read budget is shared; when only one did, it gets it all.
fn snapshot_budgets(stdout: &Ring, stderr: &Ring) -> (usize, usize) {
    match (stdout.total > 0, stderr.total > 0) {
        (true, true) => (MAX_READ_BYTES / 2, MAX_READ_BYTES - MAX_READ_BYTES / 2),
        (true, false) => (MAX_READ_BYTES, 0),
        (false, true) => (0, MAX_READ_BYTES),
        (false, false) => (0, 0),
    }
}

/// What one session's streams and process state look like right now.
/// A test-only pause between recording an exit and publishing its event.
#[cfg(test)]
mod exit_publish_pause {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use tokio::sync::Notify;

    static ENABLED: AtomicBool = AtomicBool::new(false);
    static SESSION: Mutex<Option<String>> = Mutex::new(None);
    pub(super) static REACHED: Notify = Notify::const_new();
    pub(super) static RELEASE: Notify = Notify::const_new();

    pub(super) fn arm(session: &str) {
        *SESSION.lock().unwrap_or_else(|error| error.into_inner()) = Some(session.to_owned());
        ENABLED.store(true, Ordering::SeqCst);
    }

    pub(super) fn disarm() {
        ENABLED.store(false, Ordering::SeqCst);
        *SESSION.lock().unwrap_or_else(|error| error.into_inner()) = None;
    }

    pub(super) async fn pause(session: &str) {
        if !ENABLED.load(Ordering::SeqCst) {
            return;
        }
        let matches = SESSION
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_deref()
            .is_some_and(|armed| armed == session);
        if !matches {
            return;
        }
        REACHED.notify_waiters();
        RELEASE.notified().await;
    }
}

#[derive(Default)]
struct SessionState {
    stdout: Ring,
    stderr: Ring,
    stdout_closed: bool,
    stderr_closed: bool,
    exited: bool,
    exit_code: Option<i32>,
    signal: Option<i32>,
    /// The rendered terminal grid, for a session that runs on a terminal.
    ///
    /// It is updated with every chunk the terminal's pump reads, so a screen
    /// read never has to replay the retained stream.
    terminal: Option<vt100::Parser>,
    /// When this session last produced output, for an unwatched idle limit.
    last_output_at: Option<tokio::time::Instant>,
    /// When this session's last one-shot watch was spent or fired.
    ///
    /// The unwatched idle limit counts from whichever came last, the output or
    /// the disarm: a session that was watched for the whole idle window has
    /// not been forgotten just because its watch fired.
    watch_disarmed_at: Option<tokio::time::Instant>,
    /// Whether output arrived since the armed watch last compared its marker.
    ///
    /// Without this a watch would render the terminal (or hash the streams)
    /// ten times a second for as long as the session stays silent; only a new
    /// byte can change a marker.
    watch_dirty: bool,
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
    /// The ownership key of a background session; `None` for a Run-bound one.
    owner_key: Option<String>,
    /// A short human-readable label a background session carries.
    label: Option<String>,
    /// Whether the Space is woken when this background session exits.
    notify_on_exit: bool,
    /// Where this session's events are published, whichever channel reads
    /// them.
    hub: Arc<EventHub>,
    /// The longest a re-armed watch may stay armed on this session.
    watch_max: Duration,
    /// The generation of the last watch armed here.
    watch_seq: AtomicU64,
    /// Whether a watch is armed, so a pump can skip waking the supervisor.
    watch_armed: AtomicBool,
    /// Wakes the supervisor when a watch was armed, spent, or output arrived.
    watch_changed: Notify,
    /// The armed one-shot watch, if any.
    watch: Mutex<Option<ActiveWatch>>,
    /// The Hosted Computer's lifetime limits for this session.
    limits: Option<SessionLimits>,
    /// Why this Computer ended the session, when it did.
    stop_reason: Mutex<Option<String>>,
    /// When this session's process exited, for background retention.
    ended_at: Mutex<Option<tokio::time::Instant>>,
    /// Whether this session's start transaction is still unresolved.
    ///
    /// The exit event waits for it: a process that ended inside the start's
    /// own synchronous wait is already reported by the start's answer, and a
    /// duplicate wake would run the conversation twice.
    start_pending: AtomicBool,
    /// Wakes the exit event once the start transaction resolved.
    start_settled: Notify,
    /// Whether the start's own answer already carried this exit.
    exit_delivered: AtomicBool,
    /// Whether this session's exit was recorded but its event not published.
    ///
    /// A sync landing in that window must tell the Space to wait for the real
    /// `ProcessEnded` snapshot instead of treating the session as vanished.
    exit_pending: AtomicBool,
    /// Whether this session's start was rolled back without an answer.
    ///
    /// No Space ever learned this session's id, so its exit must not become an
    /// offline wake the next connection would replay for a session nobody can
    /// address.
    discarded: AtomicBool,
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

/// What one session's substantive change looks like to a watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WatchMarker {
    /// A terminal session's rendered screen hash.
    Screen(u64),
    /// A pipe session's two stream totals.
    ///
    /// The pair is compared as a pair: an XOR of the totals would call two
    /// different outputs the same marker.
    Streams(u64, u64),
}

/// One armed one-shot silence watch.
struct ActiveWatch {
    /// The generation this watch was armed with.
    id: u64,
    /// How long the session must stay unchanged before the watch fires.
    idle_after: Duration,
    /// The longest this watch may stay armed.
    max_wait: Duration,
    /// When the watch was armed, which bounds the whole wait.
    armed_at: tokio::time::Instant,
    /// Whether a substantive change was seen since the watch was armed.
    ///
    /// A fresh watch must not fire idle before the program did anything: a
    /// slow startup is not a prompt.
    seen_activity: bool,
    /// When the last substantive change was seen.
    last_change_at: tokio::time::Instant,
    /// The marker of the last substantive change.
    marker: WatchMarker,
    /// When the terminal is next cheap enough to render for a comparison.
    next_check_at: tokio::time::Instant,
}

/// The Hosted Computer's lifetime limits for one background session.
#[derive(Clone, Copy, Debug)]
struct SessionLimits {
    /// When the session must end whatever it does.
    max_ttl_at: Option<tokio::time::Instant>,
    /// How long it may sit with no watch and no output.
    unwatched_idle: Option<Duration>,
    /// When the session started, which the idle limit counts from before the
    /// first byte.
    created_at: tokio::time::Instant,
}

/// The events a manager publishes while a channel may or may not be reading
/// them.
///
/// One hub per manager, so a session started on an earlier connection still
/// reports its exit after the next one attached.
struct EventHub {
    inner: Mutex<EventHubState>,
}

#[derive(Default)]
struct EventHubState {
    /// The channel's forwarding task, while one is attached.
    sink: Option<tokio::sync::mpsc::UnboundedSender<SessionEvent>>,
    /// Events published while nothing read them.
    offline: VecDeque<SessionEvent>,
}

impl EventHub {
    fn new() -> Self {
        Self {
            inner: Mutex::new(EventHubState::default()),
        }
    }

    /// Records one event, either for the attached channel or for the next one.
    fn publish(&self, event: SessionEvent) {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(sink) = inner.sink.as_ref() {
            if sink.send(event.clone()).is_ok() {
                return;
            }
            // The reader left between two events: buffer for the next one
            // instead of losing this exit.
            inner.sink = None;
        }
        // A Run-bound session dies with the channel that would have answered
        // for it: keeping its notice would only evict a background wake.
        if event.is_background() {
            push_offline(&mut inner.offline, event);
        }
    }

    /// Returns events a broken channel could not queue to the next one.
    ///
    /// A channel's sender can be gone before its forwarding task notices: the
    /// events it already took from this hub would otherwise die with the
    /// socket. They go back in their original order, at the front of the
    /// offline queue because they are older than anything published since, and
    /// a channel that attached in the meantime takes them first.
    fn requeue(&self, events: Vec<SessionEvent>) {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        let mut remaining = Vec::new();
        for event in events {
            if !event.is_background() {
                continue;
            }
            if let Some(sink) = inner.sink.as_ref() {
                if sink.send(event.clone()).is_ok() {
                    continue;
                }
                inner.sink = None;
            }
            remaining.push(event);
        }
        // They were produced in this order, so the front of the queue must show
        // them in this order too: push each from the newest to the oldest.
        for event in remaining.into_iter().rev() {
            push_offline_front(&mut inner.offline, event);
        }
    }

    /// Whether one session's exit is still waiting to reach the Space.
    ///
    /// The synchronization list is queued before the offline events are
    /// attached to the new channel, so a `true` here promises the replayed
    /// `ProcessEnded` immediately after it.
    fn has_pending_exit_event(&self, owner_key: &str, session: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner.offline.iter().any(|event| {
            matches!(
                event,
                SessionEvent::Ended(ended)
                    if ended.owner_key.as_deref() == Some(owner_key) && ended.session == session
            )
        })
    }

    /// Starts one channel's delivery and returns its receiver.
    ///
    /// The offline queue enters the new channel first, under the same lock
    /// that publishes new events, so no event can overtake it or be lost in
    /// the transition.
    fn attach(&self) -> tokio::sync::mpsc::UnboundedReceiver<SessionEvent> {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner.sink = None;
        for event in inner.offline.drain(..) {
            let _ = sender.send(event);
        }
        inner.sink = Some(sender);
        receiver
    }

    /// Stops delivery: the channel's sender is dropped, so its forwarding task
    /// drains what it already received and then ends.
    fn detach(&self) {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .sink = None;
    }
}

/// Keeps one event for the next channel, evicting the least valuable one.
fn push_offline(queue: &mut VecDeque<SessionEvent>, event: SessionEvent) {
    if queue.len() < MAX_OFFLINE_EVENTS {
        queue.push_back(event);
        return;
    }
    // An exit is the stronger wake: it spends a watch's slot first, and only
    // when no watch is left does the oldest exit make room.
    let watch = queue.iter().position(SessionEvent::is_watch);
    match (watch, event.is_watch()) {
        (Some(index), _) => {
            queue.remove(index);
            queue.push_back(event);
        }
        (None, true) => {}
        (None, false) => {
            queue.pop_front();
            queue.push_back(event);
        }
    }
}

/// Keeps one older event in front of the offline queue.
///
/// A requeued event was produced before everything already waiting, so it
/// enters at the front. The same bound applies: an exit spends a watch's slot
/// first, and a watch that finds no room is dropped rather than an exit.
fn push_offline_front(queue: &mut VecDeque<SessionEvent>, event: SessionEvent) {
    if queue.len() >= MAX_OFFLINE_EVENTS {
        let watch = queue.iter().position(SessionEvent::is_watch);
        match (watch, event.is_watch()) {
            (Some(index), _) => {
                queue.remove(index);
            }
            (None, true) => return,
            (None, false) => {
                queue.pop_front();
            }
        }
    }
    queue.push_front(event);
}

impl Session {
    /// Whether this session really belongs to one Run, rather than to an owner
    /// key.
    fn is_background(&self) -> bool {
        self.owner_key.is_some()
    }

    /// Whether one request may address this session.
    ///
    /// The two identities never cross: a Run-bound session answers only its
    /// own Run, and a background session only the owner key that started it.
    fn accepts(&self, owner: SessionOwner<'_>) -> bool {
        if self.bot != owner.bot() {
            return false;
        }
        match (self.owner_key.as_deref(), owner.owner_key()) {
            (Some(stored), Some(named)) => stored == named,
            (None, None) => owner.run() == Some(self.run.as_str()),
            _ => false,
        }
    }

    /// Marks the start transaction settled: a start answer or a rollback
    /// decided the session's fate.
    fn settle_start(&self) {
        self.start_pending.store(false, Ordering::SeqCst);
        self.start_settled.notify_waiters();
    }

    /// Marks that the start's own answer already delivered this exit.
    fn settle_start_exited(&self) {
        self.exit_delivered.store(true, Ordering::SeqCst);
        self.settle_start();
    }

    /// Marks this session as one no Space ever learned about.
    ///
    /// A rolled-back start ends its process, but the exit is not news: nothing
    /// can read the session's output and the next connection would only be
    /// woken for an id it cannot address. Fencing it here, before the kill, is
    /// what keeps the exit out of the offline queue.
    fn discard(&self) {
        self.discarded.store(true, Ordering::SeqCst);
        // A cancelled start can already have output and an armed watch. With
        // the discarded flag now driving `next_timer_deadline` to None, the
        // watch must be spent too so its deadline cannot spin before the tree
        // is reaped.
        self.spend_watch();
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
                Stream::Stdout => {
                    // The terminal grid is updated from the same bytes in the
                    // same order as the stream: replaying the retained ring
                    // later could not reconstruct cursor movement or erases.
                    if let Some(terminal) = state.terminal.as_mut() {
                        terminal.process(bytes);
                    }
                    state.stdout.push(bytes);
                }
                Stream::Stderr => state.stderr.push(bytes),
            }
            state.last_output_at = Some(tokio::time::Instant::now());
            if self.watch_armed.load(Ordering::Relaxed) {
                // Only a new byte can change a watch's marker: without this
                // flag the supervisor would have to re-render the terminal
                // every 100 ms just to learn that nothing changed.
                state.watch_dirty = true;
            }
        }
        self.notify.notify_waiters();
        // A watch is rare; the flag keeps an ordinary command from waking the
        // supervisor's timer branch on every chunk.
        if self.watch_armed.load(Ordering::Relaxed) {
            self.watch_changed.notify_one();
        }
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

    /// Checks that `cursors` is a safe boundary this session can answer from,
    /// without mutating protocol state.
    ///
    /// Used before waiting in `wait_for_output` so an invalid or stale cursor
    /// fails fast instead of holding `read_lock` / `answer_lock` for up to
    /// `MAX_WAIT` (300s).
    fn check_read_cursors(&self, cursors: Cursors) -> Result<(), String> {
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
        Ok(())
    }

    /// Accepts only a cursor this session can answer without skipping bytes.
    ///
    /// The safe cursors are the boundary this session left the caller at, and a
    /// retry of the boundary the previous request asked from when its answer
    /// was lost.
    fn claim_read(&self, cursors: Cursors) -> Result<(), String> {
        self.check_read_cursors(cursors)?;
        let mut request = self
            .last_request
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *request = cursors;
        Ok(())
    }

    /// Builds one answer from the retained output and the process state.
    fn reply(&self, cursors: Cursors) -> Result<ProcessReply, String> {
        self.claim_read(cursors)?;
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let mut budget = MAX_READ_BYTES;
        let stdout = chunk(&state.stdout, cursors.stdout, budget, state.stdout_closed)?;
        budget = budget.saturating_sub(stdout.text.len());
        let stderr = chunk(&state.stderr, cursors.stderr, budget, state.stderr_closed)?;
        Ok(ProcessReply {
            watch_id: None,
            session: self.id.clone(),
            stdout,
            stderr,
            exited: state.exited,
            exit_code: state.exit_code,
            signal: state.signal,
            pty: self.pty,
            written: 0,
            note: None,
            screen: None,
        })
    }

    /// Builds one stream answer for a person's inspect without claiming a
    /// cursor or moving the shared read boundary.
    ///
    /// A person watches the newest output, so the answer is each stream's
    /// tail rather than the oldest retained page: the window shows what the
    /// program is doing now, and `lost_bytes` still says how much older output
    /// the window does not show.
    fn peek_reply(&self) -> Result<ProcessReply, String> {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let (stdout_budget, stderr_budget) = snapshot_budgets(&state.stdout, &state.stderr);
        let stdout = state.stdout.tail_chunk(stdout_budget, state.stdout_closed);
        let stderr = state.stderr.tail_chunk(stderr_budget, state.stderr_closed);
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
            screen: None,
            watch_id: None,
        })
    }

    /// Builds one screen answer without touching the stream cursors.
    ///
    /// A screen has no retained byte position: the caller asks to see what the
    /// terminal shows now, and a later stream read continues from the boundary
    /// it already had.
    fn screen_reply(&self) -> Result<ProcessReply, String> {
        if !self.pty {
            return Err(
                "this session runs over pipes, so it has no screen; read it with the stream view"
                    .to_owned(),
            );
        }
        let screen = self.screen_snapshot()?;
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        Ok(ProcessReply {
            watch_id: None,
            session: self.id.clone(),
            stdout: Chunk::default(),
            stderr: Chunk::default(),
            exited: state.exited,
            exit_code: state.exit_code,
            signal: state.signal,
            pty: self.pty,
            screen: Some(screen),
            written: 0,
            note: None,
        })
    }

    /// Renders this session's terminal as logical lines.
    fn screen_snapshot(&self) -> Result<ProcessScreen, String> {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let Some(terminal) = state.terminal.as_ref() else {
            return Err("this session does not run on a terminal".to_owned());
        };
        Ok(render_screen(terminal.screen()))
    }

    /// The text a wake or an exit carries about this session.
    ///
    /// A terminal contributes its logical lines; a pipe session contributes
    /// the newest output of both its streams. Both are bounded by
    /// [`MAX_READ_BYTES`], because the Space scrubs this text like any other
    /// answer, and neither stream may be dropped for the other: a program that
    /// printed a line and then failed on stderr still owes the error.
    fn snapshot_text(&self) -> String {
        if self.pty
            && let Ok(screen) = self.screen_snapshot()
        {
            return screen.content;
        }
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let (stdout_budget, stderr_budget) = snapshot_budgets(&state.stdout, &state.stderr);
        let stdout = decode_tail_lossy(&state.stdout.tail(stdout_budget));
        let stderr = decode_tail_lossy(&state.stderr.tail(stderr_budget));
        match (stdout.is_empty(), stderr.is_empty()) {
            (true, true) => String::new(),
            (false, true) => stdout,
            (true, false) => stderr,
            // A labeled section keeps the two streams apart: without it a
            // stack trace would read as part of the program's normal output.
            (false, false) => format!("[stdout]\n{stdout}\n[stderr]\n{stderr}"),
        }
    }

    /// The marker one watch compares to see whether the session did anything.
    fn watch_marker(&self) -> WatchMarker {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        Self::watch_marker_locked(&state)
    }

    /// The marker for a state snapshot the caller already locked.
    fn watch_marker_locked(state: &SessionState) -> WatchMarker {
        match state.terminal.as_ref() {
            Some(terminal) => WatchMarker::Screen(render_screen(terminal.screen()).hash),
            None => WatchMarker::Streams(state.stdout.total, state.stderr.total),
        }
    }

    /// Arms a new one-shot watch, returning its generation.
    ///
    /// Re-arming replaces the old watch and spends its generation, so a late
    /// duplicate of an older watch can be ignored by the Space.
    fn arm_watch(&self, idle: Duration, max_wait: Duration) -> Result<u64, String> {
        if !self.is_background() {
            return Err(
                "only a background session can arm a silence watch; this session ends with its Run"
                    .to_owned(),
            );
        }
        if self.exited() {
            return Err("this session has already ended".to_owned());
        }
        if idle.is_zero() {
            return Err("a silence watch needs a positive idle window".to_owned());
        }
        let now = tokio::time::Instant::now();
        let marker = self.watch_marker();
        let id = self.watch_seq.fetch_add(1, Ordering::SeqCst) + 1;
        // A fresh watch starts from a clean slate: output from before it was
        // armed is part of its baseline marker, not a change to render for.
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .watch_dirty = false;
        *self.watch.lock().unwrap_or_else(|error| error.into_inner()) = Some(ActiveWatch {
            id,
            idle_after: idle,
            max_wait: max_wait.max(idle),
            armed_at: now,
            seen_activity: false,
            last_change_at: now,
            marker,
            next_check_at: now,
        });
        self.watch_armed.store(true, Ordering::SeqCst);
        self.watch_changed.notify_one();
        Ok(id)
    }

    /// Applies one read's or write's watch change and reports the generation
    /// an arm made, so the Space can record the id its fired frame will carry.
    fn update_watch(&self, update: WatchUpdate) -> Result<Option<u64>, String> {
        match update {
            WatchUpdate::Disarm => {
                self.spend_watch();
                Ok(None)
            }
            WatchUpdate::Arm(idle) => self.arm_watch(idle, self.watch_max).map(Some),
        }
    }

    /// Drops the armed watch without publishing anything for it.
    fn spend_watch(&self) {
        let armed = self
            .watch
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
            .is_some();
        if armed {
            self.watch_armed.store(false, Ordering::SeqCst);
        }
        // An explicit disarm is a sign of life even when no watch was armed:
        // the Hosted unwatched budget starts from it, not from the last byte.
        let now = tokio::time::Instant::now();
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .watch_disarmed_at = Some(now);
        if armed {
            self.watch_changed.notify_one();
        }
    }

    /// Returns when the supervisor next has to look at this session.
    ///
    /// A session that already decided to end drives no timer at all: its
    /// expired limit would otherwise fire the supervisor's sleep the instant it
    /// was armed, spinning a core until the process tree is reaped. A start
    /// whose answer is not queued yet holds its watch for the same reason: the
    /// Space would receive a wake for a session id it has not been told.
    fn next_timer_deadline(&self) -> Option<tokio::time::Instant> {
        if self.discarded.load(Ordering::SeqCst)
            || self.stop_reason.lock().is_ok_and(|reason| reason.is_some())
        {
            return None;
        }
        let start_pending = self.start_pending.load(Ordering::SeqCst);
        let mut deadline = if start_pending {
            None
        } else {
            let watch = self.watch.lock().unwrap_or_else(|error| error.into_inner());
            let watch_deadline = watch.as_ref().map(|watch| {
                let mut due = watch.armed_at + watch.max_wait;
                if watch.seen_activity {
                    due = due.min(watch.last_change_at + watch.idle_after);
                }
                // The 100 ms render is only worth scheduling when a byte
                // arrived since the last one; a silent watch waits for its own
                // idle or maximum deadline instead of polling ten times a
                // second.
                if self.watch_dirty() {
                    due = due.min(watch.next_check_at);
                }
                due
            });
            drop(watch);
            watch_deadline
        };
        if let Some(limits) = self.limits {
            for at in [limits.max_ttl_at, self.unwatched_idle_deadline(limits)]
                .into_iter()
                .flatten()
            {
                deadline = Some(deadline.map_or(at, |current| current.min(at)));
            }
        }
        deadline
    }

    /// Whether output arrived since the armed watch last compared its marker.
    fn watch_dirty(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .watch_dirty
    }

    /// When this session's unwatched idle limit would end it, if it applies.
    ///
    /// The budget starts at the last sign of life, output or a spent watch: a
    /// session watched for a full idle window was not forgotten, and the Space
    /// that just answered its wake gets the whole window to act on it.
    fn unwatched_idle_deadline(&self, limits: SessionLimits) -> Option<tokio::time::Instant> {
        let ttl = limits.unwatched_idle?;
        if self.watch_armed.load(Ordering::SeqCst) {
            return None;
        }
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let from = state
            .last_output_at
            .into_iter()
            .chain(state.watch_disarmed_at)
            .max()
            .unwrap_or(limits.created_at);
        Some(from + ttl)
    }

    /// Ends a Hosted Computer's session once one of its lifetime limits is
    /// reached.
    ///
    /// The reason is recorded before the kill so the exit event can say why a
    /// program the Bot never stopped went away.
    fn service_limits(&self) {
        let Some(limits) = self.limits else {
            return;
        };
        if self.exited() || self.stop_reason.lock().is_ok_and(|reason| reason.is_some()) {
            return;
        }
        let now = tokio::time::Instant::now();
        let expired = limits.max_ttl_at.is_some_and(|deadline| now >= deadline);
        let unwatched = self
            .unwatched_idle_deadline(limits)
            .is_some_and(|deadline| now >= deadline);
        if !expired && !unwatched {
            return;
        }
        if let Ok(mut reason) = self.stop_reason.lock() {
            *reason = Some(if expired {
                "hosted_background_ttl".to_owned()
            } else {
                "hosted_background_unwatched_idle".to_owned()
            });
        }
        self.kill();
    }

    /// Checks the armed watch and fires it if it is due.
    ///
    /// The watch is spent before the event is built, so a concurrent re-arm
    /// cannot leave the old watch able to fire twice. A start whose answer is
    /// not queued yet holds its watch: a wake for a session id the Space does
    /// not know yet would run the conversation for a session it cannot name.
    fn service_watch(&self, now: tokio::time::Instant) -> Option<WatchFired> {
        if self.start_pending.load(Ordering::SeqCst) {
            return None;
        }
        let exited = self.exited();
        let mut guard = self.watch.lock().unwrap_or_else(|error| error.into_inner());
        let watch = guard.as_mut()?;
        if exited {
            *guard = None;
            self.watch_armed.store(false, Ordering::SeqCst);
            return None;
        }
        if now >= watch.next_check_at {
            // Keep the state lock from the marker through the clear: a byte
            // that lands after an unlocked compare would otherwise have its
            // watch_dirty flag cleared by this older check.
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let marker = Self::watch_marker_locked(&state);
            if marker != watch.marker {
                watch.marker = marker;
                watch.seen_activity = true;
                watch.last_change_at = now;
            }
            // The marker was compared, so nothing is stale until the next byte
            // arrives: without clearing this the supervisor would keep
            // rendering on its 100 ms debounce forever.
            state.watch_dirty = false;
            drop(state);
            watch.next_check_at = now + WATCH_MARKER_INTERVAL;
        }
        let idle = watch.seen_activity
            && now.saturating_duration_since(watch.last_change_at) >= watch.idle_after;
        let timed_out = now.saturating_duration_since(watch.armed_at) >= watch.max_wait;
        if !idle && !timed_out {
            return None;
        }
        let watch = guard.take()?;
        self.watch_armed.store(false, Ordering::SeqCst);
        drop(guard);
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .watch_disarmed_at = Some(now);
        Some(WatchFired {
            bot: self.bot.clone(),
            owner_key: self.owner_key.clone().unwrap_or_default(),
            session: self.id.clone(),
            watch_id: watch.id,
            reason: if idle {
                WatchReason::Idle
            } else {
                WatchReason::Timeout
            },
            snapshot: self.snapshot_text(),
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
    let waiting = async {
        match wait {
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
        }
    };
    tokio::pin!(waiting);
    // The supervisor is the one task that can both watch the leader and look
    // at its timers: one `select!` serves the exit, the one-shot watches, and
    // the Hosted lifetime limits without a polling task.
    let status = loop {
        // Register the settle notification before asking whether the start is
        // still pending: a settle between the check and the await used to be
        // lost, holding this supervisor for the whole drain grace.
        let settled = session.start_settled.notified();
        tokio::pin!(settled);
        settled.as_mut().enable();
        let start_pending = session.start_pending.load(Ordering::SeqCst);
        session.service_limits();
        if !start_pending
            && !session.discarded.load(Ordering::SeqCst)
            && let Some(fired) = session.service_watch(tokio::time::Instant::now())
        {
            session.hub.publish(SessionEvent::WatchFired(fired));
        }
        let deadline = session.next_timer_deadline();
        let timer = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            status = &mut waiting => break status,
            _ = settled, if start_pending => {}
            _ = session.watch_changed.notified() => {}
            _ = timer => {}
        }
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
        if !state.exited
            && !session.exit_delivered.load(Ordering::SeqCst)
            && !session.discarded.load(Ordering::SeqCst)
        {
            session.exit_pending.store(true, Ordering::SeqCst);
        }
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
    // An exit outranks a watch: the exit event is the one that ends the
    // conversation, so the watch is spent without a second wake.
    session.spend_watch();
    session.notify.notify_waiters();
    if let Ok(mut ended_at) = session.ended_at.lock() {
        *ended_at = Some(tokio::time::Instant::now());
    }
    let (exit_code, signal) = {
        let state = session
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        (state.exit_code, state.signal.map(signal_name))
    };
    let stop_reason = session
        .stop_reason
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    let snapshot = session.snapshot_text();
    // Register the settle notification before checking the flag: a start that
    // settled while the snapshot was taken must not hold this supervisor for
    // the whole grace before its exit is published.
    let settled = session.start_settled.notified();
    tokio::pin!(settled);
    settled.as_mut().enable();
    if session.start_pending.load(Ordering::SeqCst) {
        // The start's own answer may carry this exit. Give it a bounded moment
        // to settle; a start task that vanished cannot hold the supervisor.
        let _ = tokio::time::timeout(DRAIN_GRACE, settled).await;
    }
    // A start whose answer never reached the Space rolled this session back:
    // no Space knows its id, so its exit is not a wake to replay.
    if session.exit_delivered.load(Ordering::SeqCst) || session.discarded.load(Ordering::SeqCst) {
        session.exit_pending.store(false, Ordering::SeqCst);
        return;
    }
    #[cfg(test)]
    exit_publish_pause::pause(&session.id).await;
    session.hub.publish(SessionEvent::Ended(SessionEnded {
        bot: session.bot.clone(),
        run: session.run.clone(),
        session: session.id.clone(),
        owner_key: session.owner_key.clone(),
        exit_code,
        signal,
        stop_reason,
        snapshot: (!snapshot.is_empty()).then_some(snapshot),
    }));
    session.exit_pending.store(false, Ordering::SeqCst);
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

/// One supervising task, and whether the session it watches outlives its Run.
struct Supervisor {
    background: bool,
    handle: tokio::task::JoinHandle<()>,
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
    /// The Run that started it, which a background session keeps as its
    /// origin.
    run: String,
    /// The ownership key of a background session; `None` for a Run-bound
    /// session.
    owner_key: Option<String>,
    /// The request that asked for this start, so its Cancel reaches it.
    request: Option<u64>,
    cancelled: Arc<AtomicBool>,
    session: Arc<Mutex<Option<Arc<Session>>>>,
    /// Set by the commit: the session is registered and only its answer is
    /// still owed.
    committed: bool,
}

impl Starting {
    fn is_background(&self) -> bool {
        self.owner_key.is_some()
    }

    /// Whether this start belongs to one Run-bound identity.
    fn owns(&self, owner: Owner<'_>) -> bool {
        self.owner_key.is_none() && self.bot == owner.bot && self.run == owner.run
    }
}

/// One Bot's sessions plus the starts in flight.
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

    fn background_sessions_for_bot(&self, bot: &str) -> usize {
        self.sessions
            .values()
            .filter(|session| session.bot == bot && session.is_background())
            .count()
            + self
                .starting
                .values()
                .filter(|starting| {
                    starting.bot == bot && starting.is_background() && !starting.committed
                })
                .count()
    }

    fn background_sessions_for_owner(&self, bot: &str, owner_key: &str) -> usize {
        self.sessions
            .values()
            .filter(|session| session.bot == bot && session.owner_key.as_deref() == Some(owner_key))
            .count()
            + self
                .starting
                .values()
                .filter(|starting| {
                    starting.bot == bot
                        && starting.owner_key.as_deref() == Some(owner_key)
                        && !starting.committed
                })
                .count()
    }

    /// The ids whose start still owes its answer.
    ///
    /// A reclamation must never remove one of them: the start's ticket checks
    /// that its record still exists before it queues the answer, and a missing
    /// record would silently lose the session id the Space needs.
    fn unanswered(&self) -> Vec<String> {
        self.starting
            .iter()
            .filter(|(_, starting)| starting.committed)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Drops the exited background sessions whose retention has run out.
    fn reclaim_expired(&mut self, now: tokio::time::Instant) -> usize {
        let unanswered = self.unanswered();
        let before = self.sessions.len();
        self.sessions.retain(|id, session| {
            if unanswered.contains(id) || !session.is_background() || !session.exited() {
                return true;
            }
            let ended = *session
                .ended_at
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            ended.is_none_or(|ended| {
                now.saturating_duration_since(ended) < EXITED_BACKGROUND_RETENTION
            })
        });
        before - self.sessions.len()
    }

    /// Drops exited background sessions that capacity pressure may take.
    ///
    /// The requester's own exited sessions yield their slots first: they belong
    /// to the conversation asking for room, and its newest work matters more
    /// than a wake it has not read yet. Nothing else is dropped before its
    /// retention runs out: one owner's crowded quota must never flush another
    /// owner's freshly exited process from the window its wake can still read.
    fn reclaim_exited_background(
        &mut self,
        bot: &str,
        owner_key: Option<&str>,
        now: tokio::time::Instant,
    ) -> usize {
        let unanswered = self.unanswered();
        let before = self.sessions.len();
        self.sessions.retain(|id, session| {
            if unanswered.contains(id) || !session.is_background() || !session.exited() {
                return true;
            }
            let own = owner_key.is_some_and(|owner_key| {
                session.bot == bot && session.owner_key.as_deref() == Some(owner_key)
            });
            if own {
                return false;
            }
            let ended = *session
                .ended_at
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            ended.is_none_or(|ended| {
                now.saturating_duration_since(ended) < EXITED_BACKGROUND_RETENTION
            })
        });
        before - self.sessions.len()
    }
}

/// The sessions one Computer manages.
///
/// One manager belongs to one daemon process, not to one channel: a background
/// session it started survives a reconnection, and only the daemon's own end
/// takes it down. A channel that ends calls
/// [`stop_run_bound_and_wait`](Self::stop_run_bound_and_wait) instead, which
/// leaves the background sessions running.
pub struct ProcessManager {
    /// How many trees could not be confirmed ended, counted by the task that
    /// would have confirmed them.
    unconfirmed: Arc<std::sync::atomic::AtomicUsize>,
    /// Every supervising task, whether or not its session is still registered.
    ///
    /// A cancelled or rolled-back start removes its record before the tree is
    /// reaped, so the shutdown waits on this list rather than the session map.
    supervisors: Mutex<Vec<Supervisor>>,
    /// The registry is shared with the tickets, so a ticket can be moved into
    /// the task that serves its start and still roll it back when dropped.
    registry: Arc<Mutex<Registry>>,
    ids: AtomicU64,
    /// What every session id this manager makes starts with.
    ///
    /// A session id reaches the Space, which keys its sessions by it. Two
    /// managers must never produce the same id: a new boot of this machine, or
    /// two Computers in one Space process, would otherwise overwrite the
    /// other's record and its withheld window. For a daemon the scope names
    /// the Computer and a random boot id, which stays the same across
    /// reconnections of one daemon process.
    scope: String,
    /// The events every session publishes, whichever channel reads them.
    hub: Arc<EventHub>,
    /// Set by [`shutdown`](Self::shutdown): no start may commit after the
    /// manager that would answer for it has ended.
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
    /// A daemon names the Computer and its boot, so an id is unique across
    /// Computers, daemon restarts, and reconnects; the Space names the
    /// Computer it serves in its own process.
    #[must_use]
    pub fn with_scope(scope: impl Into<String>) -> Self {
        Self {
            registry: Arc::new(Mutex::new(Registry::default())),
            ids: AtomicU64::new(0),
            scope: scope.into(),
            hub: Arc::new(EventHub::new()),
            closed: Arc::new(AtomicBool::new(false)),
            supervisors: Mutex::new(Vec::new()),
            unconfirmed: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    /// Starts delivering every session event to one channel.
    ///
    /// Events published while nothing read them were queued offline; they
    /// enter the returned receiver before any later event, under the hub's own
    /// lock, so the transition loses nothing and reorders nothing.
    pub fn attach_events(&self) -> tokio::sync::mpsc::UnboundedReceiver<SessionEvent> {
        self.hub.attach()
    }

    /// Stops delivery: later events wait for the next channel.
    ///
    /// The channel's sender is dropped, so its forwarding task drains what it
    /// already holds and then ends.
    pub fn detach_events(&self) {
        self.hub.detach();
    }

    /// Returns events a broken channel took but could not deliver.
    ///
    /// The channel's forwarding task calls this when its answer queue refuses a
    /// frame: the events it already drained from the hub, and the one that
    /// failed, wait for the next connection instead of dying with the socket.
    /// Only background events are kept; a Run-bound notice has no reader left.
    pub fn requeue_events(&self, events: Vec<SessionEvent>) {
        self.hub.requeue(events);
    }

    /// Reserves a slot for one Run-bound start before any task serves it.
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
        self.reserve(bot, run, SessionScope::Run(run), request)
    }

    /// Reserves a slot for one background start.
    ///
    /// The session outlives the Run and the channel; it is reachable only by
    /// `(bot, owner_key)` afterwards. The per-owner, per-Bot, and total bounds
    /// are judged here, so a shared Bot keeps slots for its Run-bound sessions.
    pub fn reserve_background_start(
        &self,
        bot: &str,
        run: &str,
        owner_key: &str,
        request: Option<u64>,
    ) -> Result<StartTicket, String> {
        if owner_key.is_empty() || owner_key.len() > MAX_SESSION_ID_BYTES {
            return Err("the background owner key is not usable".to_owned());
        }
        self.reserve(bot, run, SessionScope::Background(owner_key), request)
    }

    fn reserve(
        &self,
        bot: &str,
        run: &str,
        scope: SessionScope<'_>,
        request: Option<u64>,
    ) -> Result<StartTicket, String> {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if self.closed.load(Ordering::SeqCst) {
            return Err("this Computer's channel has ended".to_owned());
        }
        let now = tokio::time::Instant::now();
        // Reclaim before judging the bound: an exited background session whose
        // retention ran out, and a Run-bound session whose output was read in
        // full, must not hold a slot against new work.
        registry.reclaim_expired(now);
        let unanswered = registry.unanswered();
        registry.sessions.retain(|id, session| {
            unanswered.contains(id)
                || !(session.bot == bot
                    && !session.is_background()
                    && session.exited()
                    && session.fully_read())
        });
        let refused = match scope {
            SessionScope::Run(_) => {
                if registry.sessions_for_bot(bot) < MAX_SESSIONS_PER_BOT {
                    None
                } else {
                    registry.reclaim_exited_background(bot, None, now);
                    (registry.sessions_for_bot(bot) >= MAX_SESSIONS_PER_BOT).then(|| {
                        format!(
                            "this Bot already runs {MAX_SESSIONS_PER_BOT} sessions on this Computer; stop one with process_stop first"
                        )
                    })
                }
            }
            SessionScope::Background(owner_key) => {
                let over = registry.sessions_for_bot(bot) >= MAX_SESSIONS_PER_BOT
                    || registry.background_sessions_for_bot(bot) >= MAX_BACKGROUND_PER_BOT
                    || registry.background_sessions_for_owner(bot, owner_key)
                        >= MAX_BACKGROUND_PER_OWNER_PER_BOT;
                if !over {
                    None
                } else {
                    registry.reclaim_exited_background(bot, Some(owner_key), now);
                    if registry.sessions_for_bot(bot) >= MAX_SESSIONS_PER_BOT {
                        Some(format!(
                            "this Bot already runs {MAX_SESSIONS_PER_BOT} sessions on this Computer; stop one with process_stop first"
                        ))
                    } else if registry.background_sessions_for_bot(bot) >= MAX_BACKGROUND_PER_BOT {
                        Some(format!(
                            "this Bot already runs {MAX_BACKGROUND_PER_BOT} background sessions; stop one with process_stop first"
                        ))
                    } else if registry.background_sessions_for_owner(bot, owner_key)
                        >= MAX_BACKGROUND_PER_OWNER_PER_BOT
                    {
                        Some(format!(
                            "this conversation already runs {MAX_BACKGROUND_PER_OWNER_PER_BOT} background sessions on this Bot; stop one with process_stop first"
                        ))
                    } else {
                        None
                    }
                }
            }
        };
        if let Some(message) = refused {
            return Err(message);
        }
        let id = format!(
            "{}-{}",
            self.scope,
            self.ids.fetch_add(1, Ordering::SeqCst) + 1
        );
        let owner_key = match scope {
            SessionScope::Run(_) => None,
            SessionScope::Background(owner_key) => Some(owner_key.to_owned()),
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let session = Arc::new(Mutex::new(None));
        registry.starting.insert(
            id.clone(),
            Starting {
                bot: bot.to_owned(),
                run: run.to_owned(),
                owner_key: owner_key.clone(),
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
            owner_key,
            cancelled,
            session,
            committed: false,
            answered: false,
        })
    }

    /// Starts one reserved session and returns its command's first output.
    ///
    /// The answer waits at most `request.wait` (capped at [`MAX_START_WAIT`]) for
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
        if request.background != ticket.owner_key.is_some()
            || request.owner_key != ticket.owner_key.as_deref()
        {
            return Err("the start's background choice does not match its reservation".to_owned());
        }
        if !request.background
            && (request.watch.is_some()
                || request.max_ttl.is_some()
                || request.unwatched_idle_ttl.is_some())
        {
            return Err(
                "a silence watch or a lifetime limit belongs to a background session, which this start did not reserve"
                    .to_owned(),
            );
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
            .spawn_session(
                request.command,
                request.cwd,
                pty,
                request.env,
                request.secret_files,
            )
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
        let created_at = tokio::time::Instant::now();
        let watch_max = request.watch.map_or(
            Duration::from_secs(u64::from(DEFAULT_WATCH_MAX_SECS)),
            |watch| watch.max_wait,
        );
        let limits = request.background.then(|| SessionLimits {
            max_ttl_at: request.max_ttl.map(|ttl| created_at + ttl),
            unwatched_idle: request.unwatched_idle_ttl,
            created_at,
        });
        let terminal = pty.then(|| {
            use std::num::NonZeroU16;
            vt100::Parser::new(
                NonZeroU16::new(TERMINAL_ROWS).expect("a nonzero terminal height"),
                NonZeroU16::new(TERMINAL_COLUMNS).expect("a nonzero terminal width"),
                0,
            )
        });
        let session = Arc::new(Session {
            id: ticket.id.clone(),
            bot: request.bot.to_owned(),
            run: request.run.to_owned(),
            command: request.command.to_owned(),
            pty,
            owner_key: ticket.owner_key.clone(),
            label: clean_label(request.label),
            notify_on_exit: request.notify_on_exit && request.background,
            hub: Arc::clone(&self.hub),
            watch_max,
            watch_seq: AtomicU64::new(0),
            watch_armed: AtomicBool::new(false),
            watch_changed: Notify::new(),
            watch: Mutex::new(None),
            limits,
            stop_reason: Mutex::new(None),
            ended_at: Mutex::new(None),
            start_pending: AtomicBool::new(true),
            start_settled: Notify::new(),
            exit_delivered: AtomicBool::new(false),
            exit_pending: AtomicBool::new(false),
            discarded: AtomicBool::new(false),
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
            state: Mutex::new(SessionState {
                terminal,
                ..SessionState::default()
            }),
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
        // Published before any await: a cancellation that is already waiting
        // for this start can take and kill the tree now.
        *ticket
            .session
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(Arc::clone(&session));
        // The initial watch is armed before the supervisor exists, so a process
        // that exits while the start's answer is still being built cannot make
        // the start fail on "this session has already ended": the armed watch
        // waits for the answer to settle and is spent with the exit.
        let watch_id = match request.watch {
            Some(watch) => match session.arm_watch(watch.idle, watch.max_wait) {
                Ok(id) => Some(id),
                Err(error) => {
                    // A fresh background session can only refuse a zero idle
                    // window. The child is already alive and has no supervisor
                    // yet, so hand it one that ends it before answering.
                    session.discard();
                    session.kill();
                    session.settle_start();
                    let cleanup = Supervisor {
                        background: session.is_background(),
                        handle: tokio::spawn(finish(
                            Arc::clone(&session),
                            spawned.wait,
                            Arc::clone(&self.unconfirmed),
                        )),
                    };
                    self.supervisors
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .push(cleanup);
                    return Err(error);
                }
            },
            None => None,
        };
        // The supervising task owns the `Child` from this point: every later
        // failure (a cancelled start, a broken terminal, a refused commit) only
        // asks it to end the tree, so no path is left without a supervisor.
        let supervisor = Supervisor {
            background: session.is_background(),
            handle: tokio::spawn(finish(
                Arc::clone(&session),
                spawned.wait,
                Arc::clone(&self.unconfirmed),
            )),
        };
        // Finished supervisors are reaped here, outside the lock, so a panic
        // that never confirmed a tree is counted instead of dropped.
        let finished: Vec<tokio::task::JoinHandle<()>> = {
            let mut supervisors = self
                .supervisors
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let (finished, mut active): (Vec<_>, Vec<_>) = std::mem::take(&mut *supervisors)
                .into_iter()
                .partition(|supervisor| supervisor.handle.is_finished());
            active.push(supervisor);
            *supervisors = active;
            finished
                .into_iter()
                .map(|supervisor| supervisor.handle)
                .collect()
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
            session.discard();
            session.kill();
            session.settle_start();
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
        let mut reply = match self
            .wait_for_output(
                &session,
                Cursors::default(),
                request.wait.min(MAX_START_WAIT),
                false,
            )
            .await
        {
            Ok(reply) => reply,
            Err(error) => {
                session.discard();
                session.settle_start();
                return Err(error);
            }
        };
        // A start that answered with the exit already delivered the only wake
        // this session had: its watch is not a second one to arm.
        reply.watch_id = if reply.exited { None } else { watch_id };
        // The last word on the transaction: under the registry lock, the
        // start must still be reserved, uncancelled, and on a live channel.
        // A Run that ended while the first output was awaited wins here.
        if !self.commit_start(ticket, Arc::clone(&session)) {
            session.discard();
            session.kill();
            session.settle_start();
            return Err("the start was cancelled while it waited for output".to_owned());
        }
        // The transaction stays open until the caller queues this answer: the
        // ticket settles it after the enqueue, so no watch or exit event can
        // overtake the `ProcessStart` result on the wire.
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
        // A Computer the Space runs in its own process carries no owner key on
        // the tool call, so the Run that asked is the only Space-chosen key: it
        // keeps the session reachable after the Run ends and lets the Space's
        // own stop scope name it.
        let mut request = request;
        if request.background && request.owner_key.is_none() {
            request.owner_key = Some(request.run);
        }
        let mut ticket = if request.background {
            self.reserve_background_start(
                request.bot,
                request.run,
                request.owner_key.unwrap_or(request.run),
                None,
            )?
        } else {
            self.reserve_start(request.bot, request.run, None)?
        };
        let reply = self.start(&mut ticket, runtime, request).await?;
        // No channel queues this answer: the caller reads it at once.
        if !ticket.answer(reply.exited, || true) {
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
            || entry.bot != ticket.bot
            || entry.run != ticket.run
            || entry.owner_key != ticket.owner_key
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
            session.discard();
            session.kill();
            session.settle_start();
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

    /// Reads one session's output, waiting up to `wait` (capped at [`MAX_WAIT`])
    /// for new output or, when `wait_for_exit` is true, for the process to exit.
    ///
    /// `view` selects the raw streams or the rendered terminal. A screen read
    /// touches no cursor: it answers what the terminal shows now and leaves the
    /// stream boundary exactly where it was. A read may also arm or spend a
    /// one-shot watch in the same call.
    #[allow(clippy::too_many_arguments)]
    pub async fn read<'a>(
        &self,
        owner: impl Into<SessionOwner<'a>>,
        session: &str,
        cursors: Cursors,
        wait: Duration,
        wait_for_exit: bool,
        view: ProcessReadView,
        watch: Option<WatchUpdate>,
    ) -> Result<ProcessReply, String> {
        let session = self.session(owner.into(), session)?;
        // Every validation and the whole wait come before the watch change: a
        // read the session refuses must leave the armed watch exactly as it
        // found it, so a retry does not spend a wake the caller never got.
        if !view.is_stream() {
            if wait_for_exit {
                return Err(
                    "a screen read shows the screen now and does not wait for exit; read the stream to wait"
                        .to_owned(),
                );
            }
            let mut reply = session.screen_reply()?;
            // A read that reaches a session which just ended still answers
            // what it read; only the watch it asked to arm is refused, and
            // the reply carries the exit that explains why.
            let watch_id = match watch {
                Some(update) => match session.update_watch(update) {
                    Ok(id) => id,
                    Err(_) if session.exited() => None,
                    Err(error) => return Err(error),
                },
                None => None,
            };
            reply.watch_id = watch_id;
            return Ok(reply);
        }
        let mut reply = self
            .wait_for_output(&session, cursors, wait, wait_for_exit)
            .await?;
        let watch_id = match watch {
            Some(update) => match session.update_watch(update) {
                Ok(id) => id,
                Err(_) if session.exited() => None,
                Err(error) => return Err(error),
            },
            None => None,
        };
        reply.watch_id = watch_id;
        Ok(reply)
    }

    /// Answers a person's inspect without moving the shared read cursor.
    ///
    /// The rendered screen never had a cursor. A stream peek answers the
    /// retained bytes from their oldest position and leaves `last_read` and
    /// `last_request` untouched, so the Model's next read continues exactly
    /// where it stopped.
    pub async fn peek<'a>(
        &self,
        owner: impl Into<SessionOwner<'a>>,
        session: &str,
        view: ProcessReadView,
    ) -> Result<ProcessReply, String> {
        let session = self.session(owner.into(), session)?;
        if !view.is_stream() {
            return session.screen_reply();
        }
        session.peek_reply()
    }

    /// Writes text, or delivers one signal, into one session.
    ///
    /// A write may also arm or spend a one-shot watch: the program often
    /// answers a write with a prompt, and arming here saves a round trip.
    #[allow(clippy::too_many_arguments)]
    pub async fn write<'a>(
        &self,
        owner: impl Into<SessionOwner<'a>>,
        session: &str,
        input: Option<&str>,
        signal: Option<ProcessSignal>,
        watch: Option<WatchUpdate>,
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
        let session = self.session(owner.into(), session)?;
        let mut written = 0;
        let mut note = None;
        if let Some(text) = input {
            written = session.write_text(text).await?;
        } else if let Some(signal) = signal {
            session.signal(signal).await?;
            note = signal_note(cfg!(windows), session.pty, signal);
        }
        // The input already reached the program: a process that chose this
        // moment to exit must not turn that delivery into an error. Its watch
        // cannot be armed any more, so the answer says the session ended with
        // no watch instead of failing the write.
        let watch_id = match watch {
            Some(update) => match session.update_watch(update) {
                Ok(id) => id,
                Err(_) if session.exited() => None,
                Err(error) => return Err(error),
            },
            None => None,
        };
        Ok(ProcessReply {
            session: session.id.clone(),
            stdout: Chunk::default(),
            stderr: Chunk::default(),
            exited: session.exited(),
            exit_code: None,
            signal: None,
            pty: session.pty,
            screen: None,
            written,
            note,
            watch_id,
        })
    }

    /// Stops one session and answers the output it had not delivered yet.
    ///
    /// The tree is asked to end again while the stop waits, so an identity
    /// the platform could not read a moment ago is retried. The record is
    /// removed only once the exit is recorded: a leader that outlived the
    /// stop's grace may still be running, and its record is what lets a later
    /// stop, the Run's end, or the channel's end still reach it.
    pub async fn stop<'a>(
        &self,
        owner: impl Into<SessionOwner<'a>>,
        session: &str,
        cursors: Cursors,
    ) -> Result<ProcessReply, String> {
        let session = self.session(owner.into(), session)?;
        // Signal the process tree before waiting on `read_lock`: a concurrent
        // `read(wait_ms)` holding `read_lock` wakes immediately once the exit
        // lands instead of stalling this stop for up to `MAX_WAIT` (300s).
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
        let reply = session.reply(cursors)?;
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
        self.list_for(owner.bot, owner.run, None, false).await
    }

    /// Lists one Run's sessions plus the background sessions a request names.
    ///
    /// `include_all_background` is the Space's calibration sweep: it asks what
    /// the Computer really runs for the Bot, whichever owner started it.
    pub async fn list_for(
        &self,
        bot: &str,
        run: &str,
        owner_key: Option<&str>,
        include_all_background: bool,
    ) -> ProcessListReply {
        let registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut sessions: Vec<ProcessInfo> = registry
            .sessions
            .values()
            .filter(|session| {
                if !session.is_background() {
                    session.bot == bot && session.run == run
                } else if include_all_background {
                    session.bot == bot
                } else {
                    owner_key.is_some_and(|owner_key| {
                        session.bot == bot && session.owner_key.as_deref() == Some(owner_key)
                    })
                }
            })
            .map(|session| session.info())
            .collect();
        sessions.sort_by(|left, right| left.session.cmp(&right.session));
        ProcessListReply { sessions }
    }

    /// Lists every background session this Computer still holds.
    ///
    /// A reconnect compares this with the sessions the Space remembers, and a
    /// session the Space stopped waiting for can still be read afterwards.
    pub fn background_sessions(&self) -> Vec<ProcessInfo> {
        let registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut sessions: Vec<ProcessInfo> = registry
            .sessions
            .values()
            .filter(|session| session.is_background())
            .map(|session| session.info())
            .collect();
        sessions.sort_by(|left, right| left.session.cmp(&right.session));
        sessions
    }

    /// Describes every background session for a reconnecting channel.
    ///
    /// The cursors are the boundary this Computer last answered on, so a Space
    /// that lost its memory resumes the same stream instead of asking from a
    /// byte the Computer never sent. A session whose exit event is still
    /// waiting in the offline queue is flagged: this list is queued before
    /// those events are attached, so the Space can wait for the real snapshot
    /// instead of waking on an empty one.
    pub fn sync_sessions(&self) -> Vec<SyncedProcessSession> {
        let registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut sessions: Vec<SyncedProcessSession> = registry
            .sessions
            .values()
            .filter(|session| session.is_background())
            .map(|session| {
                let state = session
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let last_read = *session
                    .last_read
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let owner_key = session.owner_key.clone().unwrap_or_default();
                // Read the in-flight flag first: finish sets it before
                // `state.exited` and clears it after the hub has the event,
                // so this order never exposes exited=true with no pending
                // source between the two.
                let has_pending_exit_event = session.exit_pending.load(Ordering::SeqCst)
                    || self.hub.has_pending_exit_event(&owner_key, &session.id);
                SyncedProcessSession {
                    bot: session.bot.clone(),
                    owner_key,
                    session: session.id.clone(),
                    pty: session.pty,
                    running: !state.exited,
                    exit_code: state.exit_code,
                    has_pending_exit_event,
                    stdout_cursor: last_read.stdout,
                    stderr_cursor: last_read.stderr,
                }
            })
            .collect();
        sessions.sort_by(|left, right| left.session.cmp(&right.session));
        sessions
    }

    /// Ends every Run-bound session one Run owns, and forgets its records.
    ///
    /// The Space sends this after the Run ended. It cannot wait for the exits:
    /// it runs where the Run's terminal event was observed, so it signals the
    /// trees and lets their own tasks record the endings. The records are
    /// removed here, because a cancelled Run's unread output, private files,
    /// and slots must not outlive it: its Model is never going to read them,
    /// and a background session of the same Bot must keep running.
    pub fn cancel_run(&self, owner: Owner<'_>) {
        let (removed, started): (Vec<Arc<Session>>, Vec<Arc<Session>>) = {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let ids: Vec<String> = registry
                .sessions
                .iter()
                .filter(|(_, session)| !session.is_background() && session.accepts(owner.into()))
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
        for session in removed {
            session.kill();
            session.settle_start();
        }
        for session in started {
            session.discard();
            session.kill();
            session.settle_start();
        }
    }

    /// Ends background sessions one scope names, and forgets their records.
    ///
    /// This is the Space's cascade frame: a Bot deleted or moved, a grant
    /// narrowed, a member removed, a Board archived, or a Computer reset. It
    /// names no request and answers nothing, exactly like a Run's end.
    ///
    /// An absent `owner_key` means every background session of the Bot; a
    /// present `session` narrows the scope to that one session. Run-bound
    /// sessions are never touched: a Run's end has its own notice.
    pub fn stop_scope(&self, bot: &str, owner_key: Option<&str>, session: Option<&str>) {
        let named = session;
        let matches_scope = |starting: &Starting| {
            starting.bot == bot
                && starting.is_background()
                && owner_key
                    .is_none_or(|owner_key| starting.owner_key.as_deref() == Some(owner_key))
        };
        let (removed, started): (Vec<Arc<Session>>, Vec<Arc<Session>>) = {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let ids: Vec<String> = registry
                .sessions
                .iter()
                .filter(|(id, session)| {
                    session.bot == bot
                        && session.is_background()
                        && owner_key
                            .is_none_or(|owner_key| session.owner_key.as_deref() == Some(owner_key))
                        && named.is_none_or(|named| id.as_str() == named)
                })
                .map(|(id, _)| id.clone())
                .collect();
            let removed = ids
                .into_iter()
                .filter_map(|id| registry.sessions.remove(&id))
                .collect();
            let tokens: Vec<String> = registry
                .starting
                .iter()
                .filter(|(id, starting)| {
                    matches_scope(starting) && named.is_none_or(|named| id.as_str() == named)
                })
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
        for session in removed {
            session.kill();
            session.settle_start();
        }
        for session in started {
            session.discard();
            session.kill();
            session.settle_start();
        }
    }

    /// Drops the background sessions whose retention ran out.
    ///
    /// A long-lived daemon must not keep an exited session's ring and terminal
    /// grid until some unrelated start happens to reclaim it. The supervisor of
    /// each session ends with the session, so this manager-level sweep is the
    /// one owner of the timeout.
    pub fn reclaim_expired_background(&self) -> usize {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        registry.reclaim_expired(tokio::time::Instant::now())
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
            session.settle_start();
        }
    }

    /// Ends every Run-bound session and waits for its tree to be reaped.
    ///
    /// A channel that ends calls this instead of [`shutdown`](Self::shutdown):
    /// the Run-bound sessions die with the channel that would answer for them,
    /// while the background sessions keep running and reporting to the next
    /// connection. An in-flight start is cancelled here too, because its answer
    /// can no longer reach the Space that asked.
    pub async fn stop_run_bound_and_wait(&self) -> usize {
        let (removed, started, supervisors): (
            Vec<Arc<Session>>,
            Vec<Arc<Session>>,
            Vec<Supervisor>,
        ) = {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let ids: Vec<String> = registry
                .sessions
                .iter()
                .filter(|(_, session)| !session.is_background())
                .map(|(id, _)| id.clone())
                .collect();
            let removed: Vec<Arc<Session>> = ids
                .into_iter()
                .filter_map(|id| registry.sessions.remove(&id))
                .collect();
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
            let supervisors = std::mem::take(
                &mut *self
                    .supervisors
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()),
            );
            (removed, started, supervisors)
        };
        for session in removed {
            session.kill();
            session.settle_start();
        }
        for session in started {
            session.discard();
            session.kill();
            session.settle_start();
        }
        let mut background = Vec::new();
        for supervisor in supervisors {
            if supervisor.background {
                background.push(supervisor);
            } else if supervisor.handle.await.is_err() {
                self.unconfirmed.fetch_add(1, Ordering::SeqCst);
            }
        }
        // A start may have registered another supervisor while the removed
        // handles were awaited; extend keeps it instead of dropping it.
        self.supervisors
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .extend(background);
        self.unconfirmed.load(Ordering::SeqCst)
    }

    /// Ends every session, waits for each tree, and reports what it could not
    /// confirm.
    ///
    /// The count is the number of trees whose supervisor did not finish, or
    /// panicked: a caller must treat a non-zero answer as "a tree may still run
    /// on this machine", not as a tree that ended.
    pub async fn shutdown_and_wait(&self) -> usize {
        self.shutdown();
        let supervisors: Vec<Supervisor> = std::mem::take(
            &mut *self
                .supervisors
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        // The wait is not detached: every supervisor ends because a leader the
        // platform cannot name is force-stopped after the stop grace, so this
        // returns only once each tree has been reaped or its failure counted.
        for supervisor in supervisors {
            if supervisor.handle.await.is_err() {
                self.unconfirmed.fetch_add(1, Ordering::SeqCst);
            }
        }
        // Read after the waits: a supervisor that counted its own skipped
        // sweep while this was running must be part of the answer. The counter
        // is the manager's total, so waiting twice reports the same trees
        // rather than counting them again.
        self.unconfirmed.load(Ordering::SeqCst)
    }

    /// Returns one session after checking the caller may address it.
    fn session(&self, owner: SessionOwner<'_>, id: &str) -> Result<Arc<Session>, String> {
        if id.is_empty() || id.len() > MAX_SESSION_ID_BYTES {
            return Err("this Computer has no such session".to_owned());
        }
        let registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(session) = registry.sessions.get(id) else {
            return Err(format!(
                "this Computer has no session {id:?}; it may have ended or the Computer reconnected"
            ));
        };
        if !session.accepts(owner) {
            return Err(match owner {
                SessionOwner::Run(_) => format!(
                    "session {id:?} belongs to another Run, so this Computer will not use it"
                ),
                SessionOwner::Background { .. } => format!(
                    "session {id:?} belongs to another background owner, so this Computer will not use it"
                ),
            });
        }
        Ok(Arc::clone(session))
    }

    /// Signals an owned session to end before waiting on `answer_lock`.
    ///
    /// A concurrent `ProcessRead(wait_ms)` holds `answer_lock` and `read_lock`
    /// while waiting for output or exit; triggering `session.kill()` up front wakes
    /// that read as soon as the process exits so `ProcessStop` does not stall
    /// behind a long wait while still preserving commit/enqueue order.
    #[cfg(feature = "daemon")]
    pub(crate) fn request_stop<'a>(&self, owner: impl Into<SessionOwner<'a>>, session: &str) {
        if let Ok(session) = self.session(owner.into(), session) {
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
    pub(crate) async fn answer_guard<'a>(
        &self,
        owner: impl Into<SessionOwner<'a>>,
        session: &str,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
        let session = self.session(owner.into(), session)?;
        Ok(Arc::clone(&session.answer_lock).lock_owned().await)
    }

    /// Waits up to `wait` for output or the session's end, then answers.
    ///
    /// When `wait_for_exit` is true, intermediate output does not end the wait:
    /// the call waits until the session exits or `wait` expires.
    async fn wait_for_output(
        &self,
        session: &Arc<Session>,
        cursors: Cursors,
        wait: Duration,
        wait_for_exit: bool,
    ) -> Result<ProcessReply, String> {
        let _read = session.read_lock.lock().await;
        session.check_read_cursors(cursors)?;
        let wait = wait.min(MAX_WAIT);
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let notified = session.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let ready = if wait_for_exit {
                session.exited()
            } else {
                session.has_output(cursors) || session.exited()
            };
            if ready {
                break;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(remaining, notified).await;
        }
        let reply = session.reply(cursors)?;
        session.remember_read(Cursors {
            stdout: reply.stdout.next_cursor,
            stderr: reply.stderr.next_cursor,
        });
        Ok(reply)
    }
}

impl Session {
    /// Describes this session for a listing.
    fn info(&self) -> ProcessInfo {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        ProcessInfo {
            session: self.id.clone(),
            command: self.command.clone(),
            label: self.label.clone(),
            background: self.is_background(),
            owner_key: self.owner_key.clone(),
            pty: self.pty,
            watch_armed: self.watch_armed.load(Ordering::SeqCst),
            notify_on_exit: self.notify_on_exit,
            exited: state.exited,
            stdout_cursor: state.stdout.retained_start(),
            stderr_cursor: state.stderr.retained_start(),
        }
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
    /// The ownership key of a background start; `None` for a Run-bound one.
    owner_key: Option<String>,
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
    ///
    /// The start transaction settles only after the answer is in the queue:
    /// `exited` tells the ticket whether that answer already carried the
    /// session's end. A watch or an exit event published before this point
    /// could otherwise overtake the `ProcessStart` result on the wire, or wake
    /// a Space for a session id it has not been told.
    pub fn answer(&mut self, exited: bool, enqueue: impl FnOnce() -> bool) -> bool {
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
            self.answered = false;
            return false;
        }
        self.answered = true;
        let session = self
            .session
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(session) = session {
            if exited {
                // The answer already says the process ended, so the exit event
                // must not wake the conversation a second time.
                session.settle_start_exited();
            } else {
                session.settle_start();
            }
        }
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
            // No Space ever learns this session's id: fence its exit before the
            // kill so it cannot become the next connection's wake.
            session.discard();
            session.kill();
            session.settle_start();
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

/// Renders one terminal screen as logical lines.
///
/// Soft-wrapped rows are joined without a separator, so a URL or a path that
/// crossed the 120th column reads as one token and one scrub sees the whole
/// secret. A hard line keeps its leading indentation and loses only its
/// trailing blanks; the blank rows under the last line are dropped.
fn render_screen(screen: &vt100::Screen) -> ProcessScreen {
    let (rows, cols) = screen.size();
    let rows = rows.get();
    let cols = cols.get();
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for row in 0..rows {
        for col in 0..cols {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            // A wide character owns its second cell; writing that
            // continuation again would duplicate the character.
            if cell.is_wide_continuation() {
                continue;
            }
            if cell.has_contents() {
                let contents = cell.contents();
                // A cell can hold a base character and unlimited combining
                // marks; one malicious cell must not grow the snapshot without
                // bound.
                let end = floor_char_boundary(contents, MAX_CELL_BYTES);
                current.push_str(&contents[..end]);
            } else {
                current.push(' ');
            }
        }
        // A wrapped row continues on the next one: no hard line break, and no
        // trailing-blank trimming that would break a wrapped token.
        if screen.row_wrapped(row) {
            continue;
        }
        lines.push(current.trim_end().to_owned());
        current.clear();
    }
    if !current.is_empty() {
        lines.push(current.trim_end().to_owned());
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let mut content = lines.join("\n");
    let end = floor_char_boundary(&content, MAX_READ_BYTES);
    content.truncate(end);
    let (cursor_row, cursor_col) = screen.cursor_position();
    ProcessScreen {
        columns: cols,
        rows,
        cursor_row,
        cursor_col,
        hash: screen_hash(&content),
        content,
    }
}

/// Hashes only the rendered text.
///
/// Cursor position, its blink state, colors, and the window title are all
/// deliberately left out: a terminal that only blinks its cursor is idle, and
/// an animated title must not keep a watch from firing.
fn screen_hash(content: &str) -> u64 {
    let digest = Sha256::digest(content.as_bytes());
    u64::from_be_bytes(
        digest[..8]
            .try_into()
            .expect("a SHA-256 digest holds at least eight bytes"),
    )
}

/// Cuts `limit` down to the nearest character boundary of `text`.
fn floor_char_boundary(text: &str, limit: usize) -> usize {
    let mut limit = limit.min(text.len());
    while limit > 0 && !text.is_char_boundary(limit) {
        limit -= 1;
    }
    limit
}

/// The name of the signal that ended one process, for an exit event.
#[cfg(unix)]
fn signal_name(signal: i32) -> String {
    let name = match signal {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGUSR2 => "SIGUSR2",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        _ => return format!("signal {signal}"),
    };
    name.to_owned()
}

/// The name of the signal that ended one process, for an exit event.
#[cfg(not(unix))]
fn signal_name(signal: i32) -> String {
    format!("signal {signal}")
}

/// Cleans one background session's display label.
///
/// A label is shown to a person, so control and bidirectional formatting
/// characters are removed rather than escaped: a Bot must not be able to make
/// the process list read differently from what it is.
fn clean_label(label: Option<&str>) -> Option<String> {
    let label = label?;
    let cleaned: String = label
        .trim()
        .chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(
                    character,
                    '\u{061c}'
                        | '\u{200e}'
                        | '\u{200f}'
                        | '\u{2028}'
                        | '\u{2029}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
        .take(MAX_LABEL_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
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
fn chunk(ring: &Ring, cursor: u64, budget: usize, closed: bool) -> Result<Chunk, String> {
    let (start, bytes, lost) = ring.read(cursor, budget)?;
    let reaches_last = start + bytes.len() as u64 == ring.total;
    let at_stream_end = closed && reaches_last;
    let (text, consumed) = decode(&bytes, at_stream_end);
    let next_cursor = start + consumed as u64;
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

/// Decodes one stream's newest tail for a one-shot snapshot.
///
/// The tail usually begins in the middle of whatever the ring evicted last: an
/// overwritten window of Chinese text starts on a continuation byte
/// (`0x80..=0xBF`) two times out of three. The cursor decoder stops at the
/// first byte it cannot complete, which would throw away the other 16,383
/// readable bytes. A snapshot has no next page to carry a partial character
/// to, so the orphaned continuation bytes (at most the three a four-byte
/// character owns) are skipped and the rest is decoded whole; an invalid byte
/// inside the tail becomes a replacement character without truncating what
/// follows it.
fn decode_tail_lossy(bytes: &[u8]) -> String {
    let skip = bytes
        .iter()
        .take(3)
        .take_while(|byte| (0x80..=0xBF).contains(*byte))
        .count();
    String::from_utf8_lossy(&bytes[skip..]).into_owned()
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
    use crate::channel::{ProcessReadView, ProcessSignal};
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("the session starts");
        let mut cursors = Cursors::default();
        let mut text = reply.stdout.text.clone();
        cursors.stdout = reply.stdout.next_cursor;
        for _ in 0..20 {
            let reply = manager
                .read(
                    owner,
                    &reply.session,
                    cursors,
                    Duration::from_secs(5),
                    false,
                    ProcessReadView::Stream,
                    None,
                )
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                false,
                ProcessReadView::Stream,
                None,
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
                        cwd: None,
                        pty: false,
                        wait: Duration::from_millis(0),
                        env: &[],
                        secret_files: &[],
                        background: false,
                        owner_key: None,
                        label: None,
                        notify_on_exit: false,
                        watch: None,
                        max_ttl: None,
                        unwatched_idle_ttl: None,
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                    cwd: None,
            pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("the session starts");
        manager
            .write(owner, &reply.session, Some("hello\n"), None, None)
            .await
            .expect("the session receives input");
        manager
            .write(owner, &reply.session, None, Some(ProcessSignal::Eof), None)
            .await
            .expect("the session receives end-of-file");
        let mut cursors = Cursors::default();
        let mut text = String::new();
        for _ in 0..20 {
            let reply = manager
                .read(
                    owner,
                    &reply.session,
                    cursors,
                    Duration::from_secs(5),
                    false,
                    ProcessReadView::Stream,
                    None,
                )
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
            cwd: None,
            pty: false,
            wait: Duration::from_millis(0),
            env: &[],
            secret_files: &[],
            background: false,
            owner_key: None,
            label: None,
            notify_on_exit: false,
            watch: None,
            max_ttl: None,
            unwatched_idle_ttl: None,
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
                        cwd: None,
                        pty: false,
                        wait: Duration::from_millis(0),
                        env: &[],
                        secret_files: &[],
                        background: false,
                        owner_key: None,
                        label: None,
                        notify_on_exit: false,
                        watch: None,
                        max_ttl: None,
                        unwatched_idle_ttl: None,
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
            manager.session(owner.into(), &started[0]).is_err(),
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
        let mut events = manager.attach_events();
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
                cwd: None,
                pty: false,
                wait: Duration::from_secs(2),
                env: &[],
                secret_files: &[],
                background: false,
                owner_key: None,
                label: None,
                notify_on_exit: false,
                watch: None,
                max_ttl: None,
                unwatched_idle_ttl: None,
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
        // Join every supervisor before judging the event channel: waiting on
        // the PID alone leaves the finish task's publish racing this check.
        let _ = manager.shutdown_and_wait().await;
        assert!(
            events.try_recv().is_err(),
            "a cancelled start the Space never learned must emit no ghost exit"
        );
    }

    /// A Run end that cancels a start before its answer also discards the
    /// uncommitted session: no ghost exit may reach the next connection.
    #[tokio::test]
    async fn a_run_end_cancels_an_uncommitted_start_without_a_ghost_exit() {
        let (directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let mut events = manager.attach_events();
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
                cwd: None,
                pty: false,
                wait: Duration::from_secs(2),
                env: &[],
                secret_files: &[],
                background: false,
                owner_key: None,
                label: None,
                notify_on_exit: false,
                watch: None,
                max_ttl: None,
                unwatched_idle_ttl: None,
            },
        );
        tokio::pin!(starting);
        let cancel = async {
            let pid = wait_for_pid(&pid_file).await;
            manager.cancel_run(owner);
            pid
        };
        let (started, pid) = tokio::join!(starting, cancel);
        assert!(started.is_err(), "a Run-cancelled start never commits");
        wait_for_exit(pid).await;
        let _ = manager.shutdown_and_wait().await;
        assert!(
            events.try_recv().is_err(),
            "a Run-cancelled uncommitted start emits no ghost exit"
        );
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
            !ticket.answer(false, || {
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
                        cwd: None,
                        pty: false,
                        wait: Duration::from_millis(0),
                        env: &[],
                        secret_files: &[],
                        background: false,
                        owner_key: None,
                        label: None,
                        notify_on_exit: false,
                        watch: None,
                        max_ttl: None,
                        unwatched_idle_ttl: None,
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[("NEHA_TEST_SECRET".to_owned(), "delivered-value".to_owned())],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("the session starts");
        let cursor = Cursors {
            stdout: started.stdout.next_cursor,
            stderr: 0,
        };
        let (left, right) = tokio::join!(
            manager.read(
                owner,
                &started.session,
                cursor,
                Duration::ZERO,
                false,
                ProcessReadView::Stream,
                None
            ),
            manager.read(
                owner,
                &started.session,
                cursor,
                Duration::ZERO,
                false,
                ProcessReadView::Stream,
                None
            ),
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
                false,
                ProcessReadView::Stream,
                None,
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                false,
                ProcessReadView::Stream,
                None,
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
            manager.read(
                owner,
                &started.session,
                retry,
                Duration::ZERO,
                false,
                ProcessReadView::Stream,
                None
            ),
            manager.read(
                owner,
                &started.session,
                next,
                Duration::ZERO,
                false,
                ProcessReadView::Stream,
                None
            ),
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
                false,
                ProcessReadView::Stream,
                None,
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
            .write(
                owner,
                &reply.session,
                None,
                Some(ProcessSignal::Interrupt),
                None,
            )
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
                    cwd: None,
                    pty: true,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
            .write(owner, &reply.session, Some("xenon\n"), None, None)
            .await
            .expect("the session receives input");
        // The end-of-file ends the filter, so its output is complete.
        manager
            .write(owner, &reply.session, None, Some(ProcessSignal::Eof), None)
            .await
            .expect("the session receives end-of-file");
        let mut cursors = Cursors::default();
        let mut text = reply.stdout.text.clone();
        for _ in 0..20 {
            let reply = manager
                .read(
                    owner,
                    &reply.session,
                    cursors,
                    Duration::from_secs(5),
                    false,
                    ProcessReadView::Stream,
                    None,
                )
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("the session starts");
        let session = manager
            .session(owner.into(), &reply.session)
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("the session starts");
        let session = manager
            .session(owner.into(), &started.session)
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                    cwd: None,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("the session starts");
        let pid = wait_for_pid(&pid_file).await;
        let session = manager
            .session(owner.into(), &started.session)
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
                    cwd: None,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("the session starts");
        let pid = wait_for_pid(&pid_file).await;
        let session = manager
            .session(owner.into(), &started.session)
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
                    cwd: None,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                    cwd: None,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                .read(
                    owner,
                    &started.session,
                    cursors,
                    Duration::ZERO,
                    false,
                    ProcessReadView::Stream,
                    None,
                )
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
            .read(
                owner,
                &started.session,
                Cursors::default(),
                Duration::ZERO,
                false,
                ProcessReadView::Stream,
                None,
            )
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                .read(
                    owner,
                    &started.session,
                    cursors,
                    Duration::ZERO,
                    false,
                    ProcessReadView::Stream,
                    None,
                )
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                .read(
                    owner,
                    &started.session,
                    cursors,
                    Duration::ZERO,
                    false,
                    ProcessReadView::Stream,
                    None,
                )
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
                    cwd: None,
                    pty: false,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                false,
                ProcessReadView::Stream,
                None,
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
                    cwd: None,
                    pty: true,
                    wait: Duration::from_secs(5),
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("the terminal session starts");
        assert!(reply.pty, "the session really runs on a terminal");
        manager
            .write(owner, &reply.session, Some("hello\n"), None, None)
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
                .read(
                    owner,
                    &reply.session,
                    cursors,
                    Duration::from_secs(5),
                    false,
                    ProcessReadView::Stream,
                    None,
                )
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
            .write(
                owner,
                &reply.session,
                None,
                Some(ProcessSignal::Interrupt),
                None,
            )
            .await
            .expect("the interrupt reaches the session");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut exited = false;
        while std::time::Instant::now() < deadline {
            let reply = manager
                .read(
                    owner,
                    &reply.session,
                    cursors,
                    Duration::from_secs(5),
                    false,
                    ProcessReadView::Stream,
                    None,
                )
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
                    cwd: None,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                    false,
                    ProcessReadView::Stream,
                    None,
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

    #[cfg(unix)]
    #[tokio::test]
    async fn wait_for_exit_waits_past_intermediate_output_and_returns_on_exit() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-wfe",
            run: "run-wfe",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf 'step1\\n'; sleep 0.15; printf 'step2\\n'; exit 7",
                    cwd: None,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("session starts");
        let cursors = Cursors {
            stdout: started.stdout.next_cursor,
            stderr: started.stderr.next_cursor,
        };
        let begin = std::time::Instant::now();
        let reply = manager
            .read(
                owner,
                &started.session,
                cursors,
                Duration::from_secs(10),
                true,
                ProcessReadView::Stream,
                None,
            )
            .await
            .expect("wait_for_exit read succeeds");
        let combined = format!("{}{}", started.stdout.text, reply.stdout.text);
        assert!(reply.exited, "must wait until process exits: {reply:?}");
        assert_eq!(reply.exit_code, Some(7));
        assert!(combined.contains("step1"), "{combined:?}");
        assert!(combined.contains("step2"), "{combined:?}");
        assert!(
            begin.elapsed() < Duration::from_secs(5),
            "must return promptly on natural exit, waited {:?}",
            begin.elapsed()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wait_for_exit_returns_buffered_output_when_deadline_expires() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-wfe-timeout",
            run: "run-wfe-timeout",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf 'still-working\\n'; exec sleep 30",
                    cwd: None,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("session starts");
        let cursors = Cursors {
            stdout: started.stdout.next_cursor,
            stderr: started.stderr.next_cursor,
        };
        let reply = manager
            .read(
                owner,
                &started.session,
                cursors,
                Duration::from_millis(200),
                true,
                ProcessReadView::Stream,
                None,
            )
            .await
            .expect("wait_for_exit timeout returns reply");
        assert!(!reply.exited, "long process has not exited yet: {reply:?}");
        let combined = format!("{}{}", started.stdout.text, reply.stdout.text);
        assert!(combined.contains("still-working"), "{combined:?}");
        let _ = manager
            .stop(
                owner,
                &started.session,
                Cursors {
                    stdout: reply.stdout.next_cursor,
                    stderr: reply.stderr.next_cursor,
                },
            )
            .await;
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_stop_wakes_wait_for_exit_read_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = LocalRuntime::managed(dir.path().to_path_buf()).unwrap();
        let manager = std::sync::Arc::new(ProcessManager::new());
        let owner = Owner {
            bot: "bot-wfe-stop",
            run: "run-wfe-stop",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf 'started\\n'; exec sleep 30",
                    cwd: None,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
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
                        bot: "bot-wfe-stop",
                        run: "run-wfe-stop",
                    },
                    &read_session,
                    cursors,
                    Duration::from_secs(300),
                    true,
                    ProcessReadView::Stream,
                    None,
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let begin = std::time::Instant::now();
        let stopped = tokio::time::timeout(
            Duration::from_secs(5),
            manager.stop(owner, &started.session, cursors),
        )
        .await
        .expect("stop must not block behind a 300s wait_for_exit read")
        .expect("stop succeeds");
        let read_reply = tokio::time::timeout(Duration::from_secs(5), reader)
            .await
            .expect("wait_for_exit read wakes promptly on stop")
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

    #[cfg(unix)]
    #[tokio::test]
    async fn invalid_cursor_fails_fast_without_waiting_for_exit() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-invalid-cursor",
            run: "run-invalid-cursor",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "exec sleep 30",
                    cwd: None,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("session starts");
        let invalid = Cursors {
            stdout: started.stdout.next_cursor + 42,
            stderr: 0,
        };
        let begin = std::time::Instant::now();
        let result = manager
            .read(
                owner,
                &started.session,
                invalid,
                Duration::from_secs(300),
                true,
                ProcessReadView::Stream,
                None,
            )
            .await;
        let error = result.expect_err("invalid cursor must be refused");
        assert!(error.contains("cursor"), "{error}");
        assert!(
            begin.elapsed() < Duration::from_secs(1),
            "invalid cursor waited {:?} instead of failing fast",
            begin.elapsed()
        );
        let _ = manager
            .stop(
                owner,
                &started.session,
                Cursors {
                    stdout: started.stdout.next_cursor,
                    stderr: started.stderr.next_cursor,
                },
            )
            .await;
    }
}

#[cfg(test)]
mod background_tests {
    //! Tests for the daemon-level background sessions, the rendered terminal
    //! screen, the one-shot watch, and the offline event queue.

    use std::num::NonZeroU16;
    use std::sync::Arc;
    use std::time::Duration;

    use super::{
        Cursors, MAX_OFFLINE_EVENTS, MAX_READ_BYTES, Owner, ProcessManager, Session, SessionEvent,
        SessionOwner, StartRequest, WatchReason, WatchRequest, WatchUpdate, exit_publish_pause,
        render_screen,
    };
    use crate::channel::ProcessReadView as View;

    /// One temporary workspace and its managed runtime.
    fn workspace() -> (tempfile::TempDir, super::super::LocalRuntime) {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let runtime = super::super::LocalRuntime::new(directory.path()).expect("a managed runtime");
        (directory, runtime)
    }

    /// A Run-bound request with the defaults every legacy test used.
    fn request<'a>(bot: &'a str, run: &'a str, command: &'a str) -> StartRequest<'a> {
        StartRequest {
            bot,
            run,
            command,
            cwd: None,
            pty: false,
            wait: Duration::ZERO,
            env: &[],
            secret_files: &[],
            background: false,
            owner_key: None,
            label: None,
            notify_on_exit: false,
            watch: None,
            max_ttl: None,
            unwatched_idle_ttl: None,
        }
    }

    /// A background request for one owner.
    fn background<'a>(
        bot: &'a str,
        run: &'a str,
        owner_key: &'a str,
        command: &'a str,
    ) -> StartRequest<'a> {
        StartRequest {
            background: true,
            owner_key: Some(owner_key),
            notify_on_exit: true,
            ..request(bot, run, command)
        }
    }

    /// One session's internals, reached the way the manager reaches them.
    fn internals<'a>(
        manager: &ProcessManager,
        owner: SessionOwner<'a>,
        session: &str,
    ) -> Arc<Session> {
        manager
            .session(owner, session)
            .expect("the session is registered")
    }

    #[tokio::test]
    async fn a_background_session_survives_the_channel_and_a_run_bound_one_does_not() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let run = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let background = manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-1", "sleep 30"),
            )
            .await
            .expect("the background session starts");
        manager
            .start_now(&runtime, request("bot-1", "run-1", "sleep 30"))
            .await
            .expect("the Run-bound session starts");

        // This is what one channel's end does: it ends the Run-bound sessions
        // and leaves the manager running for the next connection.
        assert_eq!(manager.stop_run_bound_and_wait().await, 0);
        assert!(
            manager.list(run).await.sessions.is_empty(),
            "a Run-bound session dies with the channel that started it"
        );
        let surviving = manager.background_sessions();
        assert_eq!(surviving.len(), 1, "the background session stays");
        assert_eq!(surviving[0].session, background.session);
        assert_eq!(surviving[0].owner_key.as_deref(), Some("owner-1"));

        let owner = SessionOwner::Background {
            bot: "bot-1",
            owner_key: "owner-1",
        };
        let synced = manager.sync_sessions();
        assert_eq!(synced.len(), 1);
        assert_eq!(synced[0].owner_key, "owner-1");
        assert!(synced[0].running);
        assert_eq!(
            manager
                .read(
                    owner,
                    &background.session,
                    Cursors::default(),
                    Duration::ZERO,
                    false,
                    View::Stream,
                    None,
                )
                .await
                .expect("the surviving session is still reachable")
                .session,
            background.session
        );
        // Neither identity reaches the other's session.
        assert!(
            manager
                .read(
                    SessionOwner::Background {
                        bot: "bot-1",
                        owner_key: "owner-2",
                    },
                    &background.session,
                    Cursors::default(),
                    Duration::ZERO,
                    false,
                    View::Stream,
                    None,
                )
                .await
                .is_err()
        );
        manager
            .stop(owner, &background.session, Cursors::default())
            .await
            .expect("the background session stops");
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    #[tokio::test]
    async fn background_quotas_hold_per_owner_per_bot_and_in_total() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        for index in 0..super::MAX_BACKGROUND_PER_OWNER_PER_BOT {
            manager
                .start_now(
                    &runtime,
                    background("bot-1", "run-1", "owner-1", "sleep 30"),
                )
                .await
                .unwrap_or_else(|error| panic!("owner session {index} starts: {error}"));
        }
        let refused = manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-1", "sleep 30"),
            )
            .await
            .expect_err("a fifth session for one owner is refused");
        assert!(refused.contains("conversation"), "{refused}");

        // Another member of the same shared Bot still has room.
        for _ in 0..2 {
            manager
                .start_now(
                    &runtime,
                    background("bot-1", "run-1", "owner-2", "sleep 30"),
                )
                .await
                .expect("another owner's session starts");
        }
        let refused = manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-3", "sleep 30"),
            )
            .await
            .expect_err("the Bot's background bound is refused");
        assert!(refused.contains("background sessions"), "{refused}");

        // Two of the Bot's eight slots stay free for its Run-bound sessions.
        manager
            .start_now(&runtime, request("bot-1", "run-1", "sleep 30"))
            .await
            .expect("a Run-bound session still starts");
        manager
            .start_now(&runtime, request("bot-1", "run-2", "sleep 30"))
            .await
            .expect("the second Run-bound session still starts");
        let refused = manager
            .start_now(&runtime, request("bot-1", "run-3", "sleep 30"))
            .await
            .expect_err("the Bot's total bound is refused");
        assert!(refused.contains("8 sessions"), "{refused}");
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// One terminal screen parsed from bytes, with a small size for the wrap
    /// cases.
    fn screen(bytes: &[u8], rows: u16, cols: u16) -> super::ProcessScreen {
        let mut parser = vt100::Parser::new(
            NonZeroU16::new(rows).expect("a nonzero height"),
            NonZeroU16::new(cols).expect("a nonzero width"),
            0,
        );
        parser.process(bytes);
        render_screen(parser.screen())
    }

    #[test]
    fn a_screen_joins_soft_wraps_and_trims_hard_line_ends() {
        let rendered = screen(b"abcdefghijklm", 4, 10);
        assert_eq!(
            rendered.content, "abcdefghijklm",
            "a soft wrap must not split a token"
        );
        assert_eq!((rendered.rows, rendered.columns), (4, 10));
        let indented = screen(b"  indented  \r\nnext\r\n\r\n", 8, 20);
        assert_eq!(indented.content, "  indented\nnext");
    }

    #[test]
    fn a_screen_renders_redraws_and_spinners_without_escape_codes() {
        let rendered = screen(b"\x1b[2J\x1b[Hworking 1\x1b[2J\x1b[Hworking 2", 6, 40);
        assert_eq!(rendered.content, "working 2");
        let spinner = screen("\x1b[2K\rspin -".as_bytes(), 4, 20);
        assert_eq!(spinner.content, "spin -");
        assert!(!spinner.content.contains('\u{1b}'));
    }

    #[test]
    fn one_cell_contributes_at_most_its_byte_bound() {
        let mut bytes = String::from("e");
        for _ in 0..200 {
            bytes.push('\u{0301}');
        }
        let rendered = screen(bytes.as_bytes(), 4, 20);
        assert!(
            rendered.content.len() <= super::MAX_CELL_BYTES,
            "one cell grew to {} bytes",
            rendered.content.len()
        );
        assert!(rendered.content.is_char_boundary(rendered.content.len()));
    }

    #[test]
    fn a_screen_snapshot_is_hard_capped_at_a_read() {
        let mut bytes = String::new();
        for line in 0..5_000 {
            bytes.push_str(&format!("line {line}\n"));
        }
        let rendered = screen(bytes.as_bytes(), 40, 120);
        assert!(
            rendered.content.len() <= MAX_READ_BYTES,
            "{}",
            rendered.content.len()
        );
        assert!(rendered.content.is_char_boundary(rendered.content.len()));
    }

    #[test]
    fn a_screen_hash_ignores_cursor_moves_and_the_window_title() {
        let plain = screen(b"hello", 6, 40);
        let cursor = screen(b"hello\x1b[5;5H", 6, 40);
        let title = screen(b"\x1b]0;a title\x07hello", 6, 40);
        assert_eq!(plain.content, cursor.content);
        assert_eq!(plain.content, title.content);
        assert_eq!(plain.hash, cursor.hash, "a cursor move is not activity");
        assert_eq!(plain.hash, title.hash, "a title change is not activity");
        assert_ne!(
            (plain.cursor_row, plain.cursor_col),
            (cursor.cursor_row, cursor.cursor_col),
            "the cursor position is reported separately"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_screen_read_moves_no_stream_cursor_and_a_pipe_session_refuses_one() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let terminal = manager
            .start_now(
                &runtime,
                StartRequest {
                    pty: true,
                    wait: Duration::from_secs(5),
                    ..request("bot-1", "run-1", "printf 'hello\\n'; sleep 5")
                },
            )
            .await
            .expect("the terminal session starts");
        let read = manager
            .read(
                owner,
                &terminal.session,
                Cursors::default(),
                Duration::ZERO,
                false,
                View::Screen,
                None,
            )
            .await
            .expect("the screen reads");
        let screen = read.screen.expect("a screen read answers a screen");
        assert!(screen.content.contains("hello"), "{}", screen.content);
        assert_eq!(
            read.stdout.text, "",
            "a screen read returns no stream bytes"
        );
        assert_eq!((read.stdout.cursor, read.stdout.next_cursor), (0, 0));
        // The stream boundary never moved: the same first read is still valid.
        let stream = manager
            .read(
                owner,
                &terminal.session,
                Cursors::default(),
                Duration::from_secs(5),
                false,
                View::Stream,
                None,
            )
            .await
            .expect("the stream still reads from the start");
        assert!(stream.stdout.text.contains("hello"));

        let pipe = manager
            .start_now(&runtime, request("bot-1", "run-1", "printf hi; sleep 5"))
            .await
            .expect("the pipe session starts");
        let refused = manager
            .read(
                owner,
                &pipe.session,
                Cursors::default(),
                Duration::ZERO,
                false,
                View::Screen,
                None,
            )
            .await
            .expect_err("a pipe session has no screen");
        assert!(refused.contains("stream"), "{refused}");
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    #[tokio::test]
    async fn a_watch_waits_for_activity_before_it_can_fire_idle() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let started = manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-1", "sleep 30"),
            )
            .await
            .expect("the session starts");
        let session = internals(
            &manager,
            SessionOwner::Background {
                bot: "bot-1",
                owner_key: "owner-1",
            },
            &started.session,
        );
        let armed_at = tokio::time::Instant::now();
        session
            .arm_watch(Duration::from_secs(5), Duration::from_secs(60))
            .expect("the watch arms");
        // Nothing has changed since it armed, so idle cannot fire even long
        // after its idle window.
        assert!(
            session
                .service_watch(armed_at + Duration::from_secs(30))
                .is_none(),
            "a watch must not fire before the program did anything"
        );
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    #[tokio::test]
    async fn a_watch_extends_while_output_continues_and_fires_once() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let started = manager
            .start_now(
                &runtime,
                background(
                    "bot-1",
                    "run-1",
                    "owner-1",
                    "printf 'one\\n'; sleep 0.15; printf 'two\\n'; sleep 30",
                ),
            )
            .await
            .expect("the session starts");
        let session = internals(
            &manager,
            SessionOwner::Background {
                bot: "bot-1",
                owner_key: "owner-1",
            },
            &started.session,
        );
        session
            .arm_watch(Duration::from_secs(5), Duration::from_secs(60))
            .expect("the watch arms");
        // Wait for the session's later output, so the next check sees a change.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let changed = tokio::time::Instant::now();
        assert!(
            session.service_watch(changed).is_none(),
            "the change only starts the idle clock"
        );
        assert!(
            session
                .service_watch(changed + Duration::from_secs(4))
                .is_none(),
            "less than the idle window is not idle"
        );
        let fired = session
            .service_watch(changed + Duration::from_secs(6))
            .expect("the idle window fires the watch");
        assert_eq!(fired.reason, WatchReason::Idle);
        assert!(fired.watch_id > 0);
        assert!(!fired.snapshot.is_empty());
        assert!(
            session
                .service_watch(changed + Duration::from_secs(60))
                .is_none(),
            "a watch fires once and is spent"
        );
        assert!(
            !session
                .watch_armed
                .load(std::sync::atomic::Ordering::SeqCst)
        );
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    #[tokio::test]
    async fn a_watch_times_out_without_any_activity() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let started = manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-1", "sleep 30"),
            )
            .await
            .expect("the session starts");
        let session = internals(
            &manager,
            SessionOwner::Background {
                bot: "bot-1",
                owner_key: "owner-1",
            },
            &started.session,
        );
        let armed_at = tokio::time::Instant::now();
        session
            .arm_watch(Duration::from_secs(5), Duration::from_secs(10))
            .expect("the watch arms");
        assert!(
            session
                .service_watch(armed_at + Duration::from_secs(9))
                .is_none()
        );
        let fired = session
            .service_watch(armed_at + Duration::from_secs(11))
            .expect("the maximum wait fires the watch");
        assert_eq!(fired.reason, WatchReason::Timeout);
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    #[test]
    fn a_pipe_marker_compares_both_stream_totals() {
        assert_ne!(
            super::WatchMarker::Streams(1, 2),
            super::WatchMarker::Streams(2, 1),
            "XOR would call these two different outputs the same marker"
        );
    }

    #[tokio::test]
    async fn an_exit_wins_over_an_armed_watch() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let mut events = manager.attach_events();
        manager
            .start_now(
                &runtime,
                StartRequest {
                    watch: Some(WatchRequest {
                        idle: Duration::from_secs(30),
                        max_wait: Duration::from_secs(60),
                    }),
                    ..background("bot-1", "run-1", "owner-1", "sleep 0.1")
                },
            )
            .await
            .expect("the session starts");
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event arrives")
            .expect("the channel stays open");
        let SessionEvent::Ended(ended) = event else {
            panic!("an exit must not also wake a watch");
        };
        assert_eq!(ended.exit_code, Some(0));
        assert_eq!(ended.owner_key.as_deref(), Some("owner-1"));
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    #[tokio::test]
    async fn a_quick_exit_inside_the_start_answer_is_not_sent_again() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let mut events = manager.attach_events();
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    wait: Duration::from_secs(5),
                    ..background("bot-1", "run-1", "owner-1", "true")
                },
            )
            .await
            .expect("the session starts");
        assert!(started.exited, "the start's answer already says it ended");
        match tokio::time::timeout(Duration::from_millis(300), events.recv()).await {
            Ok(Some(SessionEvent::Ended(ended))) => {
                panic!("the start answer already delivered this exit: {ended:?}")
            }
            Ok(Some(SessionEvent::WatchFired(fired))) => panic!("unexpected watch: {fired:?}"),
            // Nothing arrives: the exit was already delivered by the start.
            Ok(None) | Err(_) => {}
        }
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    #[tokio::test]
    async fn a_natural_exit_publishes_one_event_with_its_code() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let mut events = manager.attach_events();
        let started = manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-1", "sleep 0.2; exit 3"),
            )
            .await
            .expect("the session starts");
        assert!(
            !started.exited,
            "the session is still running when the start answers"
        );
        let ended = loop {
            let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
                .await
                .expect("an event arrives")
                .expect("the channel stays open");
            if let SessionEvent::Ended(ended) = event {
                break ended;
            }
        };
        assert_eq!(ended.session, started.session);
        assert_eq!(ended.exit_code, Some(3));
        assert_eq!(ended.stop_reason, None);
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    #[tokio::test]
    async fn the_offline_queue_is_bounded_and_replays_before_new_events() {
        let (_directory, _runtime) = workspace();
        let manager = ProcessManager::new();
        // No channel is attached: everything the manager publishes waits.
        for index in 0..(MAX_OFFLINE_EVENTS + 20) {
            manager
                .hub
                .publish(SessionEvent::WatchFired(super::WatchFired {
                    bot: "bot-1".to_owned(),
                    owner_key: "owner-1".to_owned(),
                    session: format!("watch-{index}"),
                    watch_id: index as u64,
                    reason: WatchReason::Idle,
                    snapshot: String::new(),
                }));
        }
        assert_eq!(
            manager.hub.inner.lock().unwrap().offline.len(),
            MAX_OFFLINE_EVENTS,
            "the offline queue is bounded"
        );
        // An exit is the stronger wake: it evicts a watch, not another exit.
        manager
            .hub
            .publish(SessionEvent::Ended(super::SessionEnded {
                bot: "bot-1".to_owned(),
                run: "run-1".to_owned(),
                session: "ended-1".to_owned(),
                owner_key: Some("owner-1".to_owned()),
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: None,
            }));
        let mut events = manager.attach_events();
        let mut ended = 0;
        let mut received = 0;
        while let Ok(Some(event)) =
            tokio::time::timeout(Duration::from_millis(50), events.recv()).await
        {
            received += 1;
            if matches!(event, SessionEvent::Ended(_)) {
                ended += 1;
            }
        }
        assert_eq!(received, MAX_OFFLINE_EVENTS);
        assert_eq!(ended, 1, "the exit event survives the pressure");
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    #[tokio::test]
    async fn a_hosted_lifetime_limit_ends_the_session_with_its_reason() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let mut events = manager.attach_events();
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    max_ttl: Some(Duration::from_millis(80)),
                    ..background("bot-1", "run-1", "owner-1", "sleep 30")
                },
            )
            .await
            .expect("the session starts");
        let ended = loop {
            let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
                .await
                .expect("the exit event arrives")
                .expect("the channel stays open");
            if let SessionEvent::Ended(ended) = event {
                break ended;
            }
        };
        assert_eq!(ended.session, started.session);
        assert_eq!(ended.stop_reason.as_deref(), Some("hosted_background_ttl"));
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    #[tokio::test]
    async fn an_unwatched_hosted_session_ends_after_its_idle_limit() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let mut events = manager.attach_events();
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    unwatched_idle_ttl: Some(Duration::from_millis(80)),
                    ..background("bot-1", "run-1", "owner-1", "sleep 30")
                },
            )
            .await
            .expect("the session starts");
        let ended = loop {
            let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
                .await
                .expect("the exit event arrives")
                .expect("the channel stays open");
            if let SessionEvent::Ended(ended) = event {
                break ended;
            }
        };
        assert_eq!(ended.session, started.session);
        assert_eq!(
            ended.stop_reason.as_deref(),
            Some("hosted_background_unwatched_idle")
        );
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    #[tokio::test]
    async fn a_reconnect_keeps_the_boot_scope_and_its_background_sessions() {
        let (_directory, runtime) = workspace();
        // One daemon process mints its manager once.
        let manager = ProcessManager::with_scope("computer-abc-boot");
        let first = manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-1", "sleep 30"),
            )
            .await
            .expect("the first connection's background session starts");
        manager
            .start_now(&runtime, request("bot-1", "run-1", "sleep 30"))
            .await
            .expect("its Run-bound session starts");
        assert_eq!(manager.stop_run_bound_and_wait().await, 0);

        // The next connection uses the same manager, so its ids stay in the
        // same boot scope and the earlier background session is still there.
        let second = manager
            .start_now(
                &runtime,
                background("bot-1", "run-2", "owner-2", "sleep 30"),
            )
            .await
            .expect("the second connection's background session starts");
        assert!(first.session.starts_with("computer-abc-boot-"));
        assert!(second.session.starts_with("computer-abc-boot-"));
        let synced = manager.sync_sessions();
        assert_eq!(synced.len(), 2, "both connections' sessions are synced");
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }
    /// The reply carries the generation the Space must record: its fired frame
    /// names it, and the Space clears the durable watch only while that
    /// generation is still the current one.
    #[tokio::test]
    async fn an_armed_watch_reports_its_generation_in_the_reply() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let started = manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-1", "sleep 30"),
            )
            .await
            .expect("the session starts");
        let owner = SessionOwner::Background {
            bot: "bot-1",
            owner_key: "owner-1",
        };
        let armed = manager
            .write(
                owner,
                &started.session,
                Some("x"),
                None,
                Some(WatchUpdate::Arm(Duration::from_secs(5))),
            )
            .await
            .expect("the write arms a watch");
        let generation = armed.watch_id.expect("the reply names the generation");
        assert!(generation > 0);
        let disarmed = manager
            .write(
                owner,
                &started.session,
                Some("y"),
                None,
                Some(WatchUpdate::Disarm),
            )
            .await
            .expect("the write disarms");
        assert_eq!(disarmed.watch_id, None, "a disarm arms nothing");
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }
    /// A person's inspect must never consume the Model's shared read cursor:
    /// the Bot continues from the byte it stopped at, even after a stream peek.
    #[tokio::test]
    async fn a_peek_does_not_move_the_shared_read_cursor() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let started = manager
            .start_now(
                &runtime,
                background(
                    "bot-1",
                    "run-1",
                    "owner-1",
                    "printf 'one\\ntwo\\n'; sleep 30",
                ),
            )
            .await
            .expect("the session starts");
        let owner = SessionOwner::Background {
            bot: "bot-1",
            owner_key: "owner-1",
        };
        let first = manager
            .read(
                owner,
                &started.session,
                Cursors::default(),
                Duration::from_secs(5),
                false,
                View::Stream,
                None,
            )
            .await
            .expect("the Bot reads");
        let before = manager
            .sync_sessions()
            .into_iter()
            .find(|sync| sync.session == started.session)
            .expect("the session syncs")
            .stdout_cursor;
        let peeked = manager
            .peek(owner, &started.session, View::Stream)
            .await
            .expect("the inspect reads");
        assert!(!peeked.stdout.text.is_empty());
        let after = manager
            .sync_sessions()
            .into_iter()
            .find(|sync| sync.session == started.session)
            .expect("the session syncs")
            .stdout_cursor;
        assert_eq!(
            before, after,
            "an inspect never moves the cursor a reconnect sync reports"
        );
        let next = manager
            .read(
                owner,
                &started.session,
                Cursors {
                    stdout: first.stdout.next_cursor,
                    stderr: first.stderr.next_cursor,
                },
                Duration::ZERO,
                false,
                View::Stream,
                None,
            )
            .await;
        assert!(
            next.is_ok(),
            "the Bot continues from its own cursor after an inspect: {next:?}"
        );
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// Waits until the manager records one background session as ended.
    async fn wait_for_background_exit(manager: &ProcessManager, session: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let exited = manager
                .background_sessions()
                .iter()
                .any(|info| info.session == session && info.exited);
            if exited {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the background session {session} exits"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Waits until the manager records one Run-bound session as ended.
    async fn wait_for_run_bound_exit(manager: &ProcessManager, owner: Owner<'_>, session: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let exited = manager
                .list(owner)
                .await
                .sessions
                .iter()
                .any(|info| info.session == session && info.exited);
            if exited {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session {session} exits"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// A tail that starts inside a multi-byte character keeps every byte after
    /// the split, instead of answering one replacement character and dropping
    /// the rest of the window.
    #[test]
    fn a_tail_snapshot_skips_a_split_character_instead_of_dropping_the_rest() {
        // The window was cut after the lead byte of a three-byte character.
        assert_eq!(super::decode_tail_lossy(b"\xadhello"), "hello");
        // At most the three continuation bytes of one character are skipped.
        assert_eq!(super::decode_tail_lossy(b"\x80\x80\x80tail"), "tail");
        // A byte that can never be a character is replaced in place; the text
        // after it must survive.
        assert_eq!(super::decode_tail_lossy(b"a\xffb"), "a\u{FFFD}b");
    }

    /// More than one read-window of Chinese output keeps its readable newest
    /// bytes, and a peek answers the tail rather than the oldest page.
    #[tokio::test]
    async fn a_pipe_snapshot_and_peek_keep_the_newest_chinese_tail() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    wait: Duration::from_secs(10),
                    ..background(
                        "bot-1",
                        "run-1",
                        "owner-1",
                        // 7000 two-character lines of 6 bytes each, with a
                        // one-byte prefix so the 16 KiB window starts inside a
                        // character.
                        "printf 'x'; i=0; while [ $i -lt 7000 ]; do printf '中文'; i=$((i+1)); done; printf 'END\\n'",
                    )
                },
            )
            .await
            .expect("the session starts");
        wait_for_background_exit(&manager, &started.session).await;
        let owner = SessionOwner::Background {
            bot: "bot-1",
            owner_key: "owner-1",
        };
        // 1 byte + 7000 * 6 + 4 bytes.
        let total: u64 = 1 + 7000 * 6 + 4;
        let session = internals(&manager, owner, &started.session);
        let snapshot = session.snapshot_text();
        assert!(
            !snapshot.contains('\u{FFFD}'),
            "a split character replaced the whole tail: {:?}",
            snapshot.chars().take(20).collect::<String>()
        );
        assert!(snapshot.contains('中'), "the Chinese tail survived");
        assert!(snapshot.ends_with("END\n"), "the newest bytes are kept");

        let peeked = manager
            .peek(owner, &started.session, View::Stream)
            .await
            .expect("the inspect reads the tail");
        assert_eq!(peeked.stdout.next_cursor, total);
        assert_eq!(
            peeked.stdout.cursor,
            total - super::MAX_READ_BYTES as u64,
            "a peek shows the newest window, not the oldest retained page"
        );
        assert_eq!(
            peeked.stdout.lost_bytes, peeked.stdout.cursor,
            "the lost count names every byte before the shown window"
        );
        assert!(
            !peeked.stdout.text.contains('\u{FFFD}'),
            "peek tail decodes"
        );
        assert!(peeked.stdout.text.ends_with("END\n"));
        assert!(peeked.stdout.text.contains('中'));
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// A process that writes to stdout and then fails on stderr keeps both in
    /// its exit snapshot; stdout having any bytes must not drop the error.
    #[tokio::test]
    async fn an_exit_snapshot_keeps_stderr_next_to_stdout() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let mut events = manager.attach_events();
        manager
            .start_now(
                &runtime,
                background(
                    "bot-1",
                    "run-1",
                    "owner-1",
                    "printf 'Building...\\n'; printf 'fatal error: boom\\n' >&2; exit 2",
                ),
            )
            .await
            .expect("the session starts");
        let ended = loop {
            let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
                .await
                .expect("the exit event arrives")
                .expect("the channel stays open");
            if let SessionEvent::Ended(ended) = event {
                break ended;
            }
        };
        assert_eq!(ended.exit_code, Some(2));
        let snapshot = ended.snapshot.expect("the exit carries the output");
        assert!(snapshot.contains("Building..."), "{snapshot}");
        assert!(snapshot.contains("fatal error: boom"), "{snapshot}");
        assert!(snapshot.contains("[stderr]"), "{snapshot}");
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// Once a Hosted limit recorded its reason, the supervisor has nothing left
    /// to schedule: the expired deadline it used to re-arm made every sleep
    /// return at once and spun a core while the tree was reaped.
    #[tokio::test]
    async fn a_stopping_session_stops_driving_its_expired_limit() {
        tokio::time::pause();
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    max_ttl: Some(Duration::from_millis(100)),
                    ..background("bot-1", "run-1", "owner-1", "sleep 30")
                },
            )
            .await
            .expect("the session starts");
        let session = internals(
            &manager,
            SessionOwner::Background {
                bot: "bot-1",
                owner_key: "owner-1",
            },
            &started.session,
        );
        // The paused clock reaches the limit; the supervisor records why the
        // session is ending and asks for the kill.
        tokio::time::advance(Duration::from_millis(150)).await;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while session
            .stop_reason
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_none()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the TTL records its reason"
            );
            tokio::task::yield_now().await;
        }
        assert_eq!(
            session.next_timer_deadline(),
            None,
            "a session that already decided to end must not re-arm its expired limit"
        );
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// A watch spent at the end of a long silence hands the session a fresh
    /// unwatched-idle window instead of the limit counting the watch time
    /// against it.
    #[tokio::test]
    async fn a_disarmed_watch_restarts_the_unwatched_idle_budget() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    unwatched_idle_ttl: Some(Duration::from_secs(30 * 60)),
                    ..background("bot-1", "run-1", "owner-1", "sleep 30")
                },
            )
            .await
            .expect("the session starts");
        let session = internals(
            &manager,
            SessionOwner::Background {
                bot: "bot-1",
                owner_key: "owner-1",
            },
            &started.session,
        );
        let limits = session.limits.expect("a hosted session has limits");
        // The session has been silent for longer than its whole budget.
        session
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .last_output_at = Some(tokio::time::Instant::now() - Duration::from_secs(45 * 60));
        session
            .arm_watch(Duration::from_secs(5), Duration::from_secs(60))
            .expect("the watch arms");
        assert_eq!(
            session.unwatched_idle_deadline(limits),
            None,
            "an armed watch suspends the unwatched budget"
        );
        // The watch fires: its armed time is the last sign of life, so the
        // full response window starts now.
        let fired_at = tokio::time::Instant::now() + Duration::from_secs(61);
        let fired = session
            .service_watch(fired_at)
            .expect("the watch reaches its maximum wait");
        assert_eq!(fired.reason, WatchReason::Timeout);
        assert_eq!(
            session.unwatched_idle_deadline(limits),
            Some(fired_at + Duration::from_secs(30 * 60)),
            "the budget restarts at the watch's disarm"
        );
        // An explicit `watch_idle_secs: 0` with no armed watch is still a
        // sign of life: a reader who checked on the session restarts its
        // response window instead of inheriting the old silence.
        let explicit_disarm = tokio::time::Instant::now();
        session.spend_watch();
        let deadline = session
            .unwatched_idle_deadline(limits)
            .expect("the hosted budget still applies");
        assert!(
            deadline >= explicit_disarm + Duration::from_secs(30 * 60),
            "the explicit disarm starts a fresh window"
        );
        session.service_limits();
        assert!(
            session
                .stop_reason
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .is_none(),
            "a just-fired watch must not be read as a forgotten session"
        );
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// A discarded start is already dead to the timer loop: even a watch it
    /// armed must not keep `next_timer_deadline` returning a deadline while
    /// the tree is reaped.
    #[tokio::test]
    async fn a_discarded_start_drives_no_timer() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    watch: Some(WatchRequest {
                        idle: Duration::from_secs(30),
                        max_wait: Duration::from_secs(60),
                    }),
                    ..background("bot-1", "run-1", "owner-1", "echo ready; sleep 30")
                },
            )
            .await
            .expect("the session starts");
        let session = internals(
            &manager,
            SessionOwner::Background {
                bot: "bot-1",
                owner_key: "owner-1",
            },
            &started.session,
        );
        assert!(
            session.next_timer_deadline().is_some(),
            "the armed watch is a real deadline before the discard"
        );
        session.discard();
        assert_eq!(
            session.next_timer_deadline(),
            None,
            "a discarded start must not keep the supervisor awake"
        );
        manager.cancel_request(1);
        session.kill();
        session.settle_start();
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// A start that answers with the exit of an already-ended process arms no
    /// watch and names none; the exit it answered already is the wake.
    #[tokio::test]
    async fn a_quick_exit_start_keeps_its_watch_out_of_the_answer() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    wait: Duration::from_secs(5),
                    watch: Some(WatchRequest {
                        idle: Duration::from_secs(10),
                        max_wait: Duration::from_secs(60),
                    }),
                    ..background("bot-1", "run-1", "owner-1", "true")
                },
            )
            .await
            .expect("a process that exits at once still starts");
        assert!(reply.exited, "the start's answer carries the exit");
        assert_eq!(
            reply.watch_id, None,
            "an ended session has no armed watch to name"
        );
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// No session event may reach the Space before the start's own answer: the
    /// Space cannot act on a session id it has not been told.
    #[tokio::test]
    async fn no_event_overtakes_the_start_answer() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let mut events = manager.attach_events();
        let mut ticket = manager
            .reserve_background_start("bot-1", "run-1", "owner-1", None)
            .expect("a background slot");
        let reply = manager
            .start(
                &mut ticket,
                &runtime,
                background(
                    "bot-1",
                    "run-1",
                    "owner-1",
                    "printf 'bye\\n'; sleep 0.05; exit 4",
                ),
            )
            .await
            .expect("the start commits");
        assert!(!reply.exited, "the process is still running as it answers");
        // The process ends while the start still owes its answer.
        wait_for_background_exit(&manager, &reply.session).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(300), events.recv())
                .await
                .is_err(),
            "an exit event must wait for the start's answer"
        );
        assert!(ticket.answer(false, || true), "the answer is queued");
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("the held exit event arrives")
            .expect("the channel stays open");
        let SessionEvent::Ended(ended) = event else {
            panic!("the held event is the exit");
        };
        assert_eq!(ended.session, reply.session);
        assert_eq!(ended.exit_code, Some(4));
        assert!(
            ended.snapshot.is_some(),
            "the real snapshot follows the answer"
        );
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// A reconnect sync promises the replayed exit it is about to deliver, so
    /// the Space waits for the real snapshot instead of waking on an empty one.
    #[tokio::test]
    async fn a_sync_flags_the_exit_still_waiting_offline() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        // Nothing is attached: the exit waits in the offline queue.
        let started = manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-1", "sleep 0.1; exit 5"),
            )
            .await
            .expect("the session starts");
        wait_for_background_exit(&manager, &started.session).await;
        let synced = manager.sync_sessions();
        assert_eq!(synced.len(), 1);
        assert!(!synced[0].running);
        assert!(
            synced[0].has_pending_exit_event,
            "the replayed exit is announced"
        );
        // Attaching drains the queue: a later sync must not promise it again.
        let mut events = manager.attach_events();
        let _ = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("the offline exit replays");
        assert!(!manager.sync_sessions()[0].has_pending_exit_event);
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// A Run-bound session ends with its Run and the channel: no next
    /// connection can address it, so its exit must not fill the offline queue.
    #[tokio::test]
    async fn a_run_bound_exit_is_not_buffered_offline() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let owner = Owner {
            bot: "bot-1",
            run: "run-1",
        };
        let started = manager
            .start_now(&runtime, request("bot-1", "run-1", "sleep 0.1; exit 2"))
            .await
            .expect("the session starts");
        wait_for_run_bound_exit(&manager, owner, &started.session).await;
        assert!(
            manager.hub.inner.lock().unwrap().offline.is_empty(),
            "a Run-bound exit has no next connection to wake"
        );
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// A start whose answer never reached the Space rolled its session back:
    /// the next connection must not be woken for an id nobody can address.
    #[tokio::test]
    async fn a_rolled_back_background_start_is_not_buffered_offline() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let mut ticket = manager
            .reserve_background_start("bot-1", "run-1", "owner-1", None)
            .expect("a background slot");
        let reply = manager
            .start(
                &mut ticket,
                &runtime,
                background("bot-1", "run-1", "owner-1", "sleep 30"),
            )
            .await
            .expect("the start commits");
        assert!(!reply.exited, "the session is running");
        // Dropping an unanswered ticket is the rollback: the Space never
        // learns this session's id, so its exit is not a wake to replay.
        drop(ticket);
        assert_eq!(manager.shutdown_and_wait().await, 0);
        assert!(
            manager.hub.inner.lock().unwrap().offline.is_empty(),
            "a session no Space learned about is not a wake"
        );
    }

    /// A read the session refuses must leave the armed watch exactly as it
    /// found it: validation failures have no side effects.
    #[tokio::test]
    async fn a_refused_read_arms_no_watch() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let started = manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-1", "sleep 30"),
            )
            .await
            .expect("the session starts");
        let owner = SessionOwner::Background {
            bot: "bot-1",
            owner_key: "owner-1",
        };
        let refused = manager
            .read(
                owner,
                &started.session,
                Cursors {
                    stdout: 9,
                    stderr: 0,
                },
                Duration::ZERO,
                false,
                View::Stream,
                Some(WatchUpdate::Arm(Duration::from_secs(5))),
            )
            .await
            .expect_err("a cursor nobody answered is refused");
        assert!(refused.contains("cursor"), "{refused}");
        let session = internals(&manager, owner, &started.session);
        assert!(
            !session
                .watch_armed
                .load(std::sync::atomic::Ordering::SeqCst),
            "a refused read arms no watch"
        );
        // A screen read that waits for exit is refused before any side effect.
        assert!(
            manager
                .read(
                    owner,
                    &started.session,
                    Cursors::default(),
                    Duration::ZERO,
                    true,
                    View::Screen,
                    Some(WatchUpdate::Arm(Duration::from_secs(5))),
                )
                .await
                .is_err()
        );
        assert!(
            !session
                .watch_armed
                .load(std::sync::atomic::Ordering::SeqCst),
            "a refused screen read arms no watch"
        );
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// A write whose input was delivered must answer even if the process chose
    /// that moment to exit and no watch can be armed any more.
    #[tokio::test]
    async fn a_write_answered_after_the_exit_still_succeeds() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    wait: Duration::from_secs(5),
                    ..background("bot-1", "run-1", "owner-1", "true")
                },
            )
            .await
            .expect("the session starts");
        assert!(started.exited, "the process has already ended");
        let reply = manager
            .write(
                SessionOwner::Background {
                    bot: "bot-1",
                    owner_key: "owner-1",
                },
                &started.session,
                None,
                Some(crate::channel::ProcessSignal::Eof),
                Some(WatchUpdate::Arm(Duration::from_secs(5))),
            )
            .await
            .expect("a delivered write whose process ended still answers");
        assert!(reply.exited);
        assert_eq!(reply.watch_id, None, "an ended session cannot arm a watch");
        // The same holds for a read that reaches the ended session: it answers
        // the tail it read instead of failing on a watch it cannot arm.
        let read = manager
            .read(
                SessionOwner::Background {
                    bot: "bot-1",
                    owner_key: "owner-1",
                },
                &started.session,
                Cursors::default(),
                Duration::ZERO,
                false,
                View::Stream,
                Some(WatchUpdate::Arm(Duration::from_secs(5))),
            )
            .await
            .expect("a read that reaches an ended session still answers");
        assert!(read.exited);
        assert_eq!(read.watch_id, None);
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// A silent armed watch waits for its own deadline instead of re-rendering
    /// the screen every 100 ms; a new byte makes the marker stale again.
    #[tokio::test]
    async fn a_silent_watch_waits_for_its_deadline_instead_of_polling() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    watch: Some(WatchRequest {
                        idle: Duration::from_secs(30),
                        max_wait: Duration::from_secs(120),
                    }),
                    ..background("bot-1", "run-1", "owner-1", "sleep 30")
                },
            )
            .await
            .expect("the session starts");
        let session = internals(
            &manager,
            SessionOwner::Background {
                bot: "bot-1",
                owner_key: "owner-1",
            },
            &started.session,
        );
        let deadline = session
            .next_timer_deadline()
            .expect("the watch still has its maximum wait");
        assert!(
            deadline > tokio::time::Instant::now() + Duration::from_secs(100),
            "a silent watch waits for its own deadline, not a 100 ms render: {deadline:?}"
        );
        // A new byte marks the marker stale; one comparison clears it again.
        session.push(super::Stream::Stdout, b"tick");
        assert!(session.watch_dirty(), "a new byte makes the marker stale");
        let compared = tokio::time::Instant::now() + Duration::from_millis(200);
        assert!(
            session.service_watch(compared).is_none(),
            "one arrival is activity, not silence"
        );
        assert!(
            !session.watch_dirty(),
            "a compared marker is not rendered again"
        );
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }

    /// Capacity pressure reclaims the requester's own retained exits, never
    /// another owner's: a wake still inside its retention window must survive.
    #[tokio::test]
    async fn capacity_pressure_keeps_another_owners_retained_exit() {
        let (_directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let mut running = Vec::new();
        for _ in 0..super::MAX_BACKGROUND_PER_OWNER_PER_BOT {
            running.push(
                manager
                    .start_now(
                        &runtime,
                        background("bot-1", "run-1", "owner-1", "sleep 30"),
                    )
                    .await
                    .expect("an owner's session starts"),
            );
        }
        let mut exited = Vec::new();
        for _ in 0..2 {
            exited.push(
                manager
                    .start_now(
                        &runtime,
                        background("bot-1", "run-1", "owner-2", "sleep 0.1"),
                    )
                    .await
                    .expect("another owner's session starts"),
            );
        }
        for started in &exited {
            wait_for_background_exit(&manager, &started.session).await;
        }
        assert_eq!(running.len(), super::MAX_BACKGROUND_PER_OWNER_PER_BOT);
        // The Bot's background slots are full: four live and two retained exits.
        let refused = manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-3", "sleep 30"),
            )
            .await
            .expect_err("an unrelated owner's retained exits keep the slots");
        assert!(refused.contains("background sessions"), "{refused}");
        // The owner whose own process exited may start again: its own retained
        // exit yields the slot, so its newest work is not blocked by its wake.
        manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-2", "sleep 30"),
            )
            .await
            .expect("its own retained exit yields a slot");
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }
    /// A reconnect that lands between recording an exit and publishing its
    /// event must treat the exit as pending, not as a vanished session, or the
    /// Space records an empty snapshot with the wake's deterministic id and
    /// drops the real one.
    #[tokio::test]
    async fn a_sync_between_exit_and_publish_reports_a_pending_exit() {
        let (directory, runtime) = workspace();
        let manager = ProcessManager::new();
        let mut events = manager.attach_events();
        let started = manager
            .start_now(
                &runtime,
                background(
                    "bot-1",
                    "run-1",
                    "owner-1",
                    "printf 'exit snapshot\\n'; while [ ! -f ready ]; do sleep 0.01; done; exit 7",
                ),
            )
            .await
            .expect("the session starts");
        exit_publish_pause::arm(&started.session);
        let reached = exit_publish_pause::REACHED.notified();
        tokio::pin!(reached);
        reached.as_mut().enable();
        std::fs::write(directory.path().join("ready"), b"go").expect("release the command");
        tokio::time::timeout(Duration::from_secs(10), reached)
            .await
            .expect("the exit paused before publishing");

        let sync = manager
            .sync_sessions()
            .into_iter()
            .find(|session| session.session == started.session)
            .expect("the session syncs");
        assert!(!sync.running, "the exit is recorded: {sync:?}");
        assert!(
            sync.has_pending_exit_event,
            "the recorded exit's event is not published yet: {sync:?}"
        );

        exit_publish_pause::RELEASE.notify_waiters();
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("the exit event arrives")
            .expect("the event channel is open");
        let SessionEvent::Ended(ended) = event else {
            panic!("expected a ProcessEnded event, got {event:?}");
        };
        assert_eq!(ended.exit_code, Some(7));
        assert!(
            ended
                .snapshot
                .as_deref()
                .is_some_and(|snapshot| snapshot.contains("exit snapshot")),
            "the real snapshot, not an empty one, carries the exit: {ended:?}"
        );
        exit_publish_pause::disarm();
        assert_eq!(manager.shutdown_and_wait().await, 0);
    }
}
