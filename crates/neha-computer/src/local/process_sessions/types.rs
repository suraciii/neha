//! The process-session protocol: what a caller sends, what the Computer
//! answers, and the limits a session is held to.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::channel::{ProcessReadView, ProcessSignal, WatchReason};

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
pub(super) const STREAM_BUFFER_BYTES: usize = 512 * 1024;
/// How long a session's exit waits for its streams to drain.
pub(super) const DRAIN_GRACE: Duration = Duration::from_secs(2);
/// How long a stop waits for the killed tree to report its exit.
pub(super) const STOP_GRACE: Duration = Duration::from_secs(2);
/// How long a session waits before it asks again for a kill the platform
/// could not confirm.
pub(super) const KILL_RETRY: Duration = Duration::from_millis(100);
/// How many exited-session notices a Computer keeps while no channel reads
/// them.
pub(super) const MAX_OFFLINE_EVENTS: usize = 64;
/// The longest one terminal cell contributes to a screen snapshot.
///
/// A cell can hold a base character plus unlimited combining marks; without a
/// bound a malicious program could make one cell allocate megabytes.
pub(super) const MAX_CELL_BYTES: usize = 32;
/// How often a watch re-renders the terminal to notice a substantive change.
///
/// A redraw is far more expensive than noticing that bytes arrived, so a
/// screen is rendered at most this often. The watch still fires at exactly
/// `idle_after` after the last check that saw a change.
pub(super) const WATCH_MARKER_INTERVAL: Duration = Duration::from_millis(100);
/// The label length a background session keeps, in characters.
pub(super) const MAX_LABEL_CHARS: usize = 64;
/// The terminal grid a managed terminal session runs on, shared with
/// [`super::pty`].
pub(crate) const TERMINAL_ROWS: u16 = 40;
/// The terminal width a managed terminal session runs on, shared with
/// [`super::pty`].
pub(crate) const TERMINAL_COLUMNS: u16 = 120;

/// How many consecutive platform errors a polling watch tolerates before it
/// reaps without a group sweep.
#[cfg(target_os = "linux")]
pub(super) const MAX_WATCH_ERRORS: usize = 50;
/// Why a start was refused: its leader could not be identified.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) const UNIDENTIFIED: &str =
    "cannot read the session's process identity, so the session was not started";
/// How often a Darwin session asks whether its leader has ended.
///
/// Darwin has no subreaper and its leader must stay unreaped until the
/// session's process group is ended (see `end_group_before_reap`), so the exit
/// cannot be learned by reaping: it is polled. Twenty milliseconds keeps a
/// waiting read's wake-up close to the exit for the cost of one `proc_pidinfo`
/// call per tick.
#[cfg(target_os = "macos")]
pub(super) const EXIT_POLL: Duration = Duration::from_millis(20);
/// How often the processes below a Darwin session's leader are sampled.
#[cfg(target_os = "macos")]
pub(super) const SAMPLE_INTERVAL: Duration = Duration::from_millis(200);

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
    pub(super) fn bot(&self) -> &str {
        match self {
            Self::Run(owner) => owner.bot,
            Self::Background { bot, .. } => bot,
        }
    }

    /// The background owner key, when this identity names one.
    pub(super) fn owner_key(&self) -> Option<&str> {
        match self {
            Self::Run(_) => None,
            Self::Background { owner_key, .. } => Some(*owner_key),
        }
    }

    /// The Run, when this identity names a Run-bound session.
    pub(super) fn run(&self) -> Option<&str> {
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
/// [`crate::channel::SyncedProcessSession`] list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    /// A session's process ended.
    Ended(SessionEnded),
    /// A one-shot silence watch fired.
    WatchFired(WatchFired),
}

impl SessionEvent {
    /// Whether this is a watch event, which offline retention may drop first.
    pub(super) fn is_watch(&self) -> bool {
        matches!(self, Self::WatchFired(_))
    }

    /// Whether this event belongs to a background session.
    ///
    /// Only a background session outlives the channel that started it, so only
    /// its events are worth keeping for the next channel. A Run-bound session
    /// ends with its Run and the channel: a Space that reconnects has already
    /// given up on it, and its notice would crowd out a real wake.
    pub(super) fn is_background(&self) -> bool {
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

fn is_zero(value: &usize) -> bool {
    *value == 0
}
