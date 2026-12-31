//! The process-session protocol: what a caller sends, what the Computer
//! answers, and the limits a session is held to.

use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use neha::coding_conversation::CodingConversationTurn;
pub use neha::computer::{
    Chunk, DEFAULT_WATCH_MAX_SECS, EXITED_BACKGROUND_RETENTION,
    MAX_PROCESS_READ_BYTES as MAX_READ_BYTES, ProcessCall, ProcessInfo, ProcessReadView,
    ProcessReply, ProcessScreen, ProcessSignal, SessionEnded, SessionEvent, WatchFired,
};

/// How many Run-bound sessions one Bot may run on one Computer at once.
///
/// A Run-bound session ends with its Run and never competes with background
/// processes for capacity: this internal safety bound stays independent of the
/// Computer's background process limit and stays above the default number of
/// parallel Runs and Subagents.
pub const MAX_RUN_SESSIONS_PER_BOT: usize = 8;
/// How many exited background processes one Computer keeps for output reads.
///
/// An exited process releases its running slot immediately; its retained
/// output stays readable for up to [`EXITED_BACKGROUND_RETENTION`] and at most
/// this many sessions, oldest evicted first.
pub const MAX_RETAINED_EXITED_BACKGROUND: usize = 64;
/// How many running background processes one Computer may have across all Bots.
///
/// A machine-wide bound independent of any single Bot, matching the industry
/// default of 20. Only running processes count; exited sessions keep their
/// output in the retention pool without holding a slot.
pub const DEFAULT_MAX_BACKGROUND_PER_COMPUTER: usize = 20;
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
/// The shortest upper bound a one-shot watch accepts, in seconds.
pub const MIN_WATCH_MAX_SECS: u32 = 10;
/// The longest upper bound a one-shot watch accepts on start, in seconds.
pub const MAX_WATCH_MAX_SECS: u32 = 1_800;
/// The longest upper bound a Space-driven adaptive backoff re-arm accepts, in
/// seconds.
pub use neha::computer::MAX_ADAPTIVE_WATCH_MAX_SECS;
/// The longest one start may wait for initial output.
pub const MAX_START_WAIT: Duration = Duration::from_secs(30);
/// The longest one read may wait for output or exit.
pub const MAX_WAIT: Duration = Duration::from_secs(300);
/// The most text one write may deliver.
pub const MAX_INPUT_BYTES: usize = 16 * 1024;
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
    /// Arm a new one-shot watch with an explicit Space-computed upper bound
    /// (for adaptive backoff on long-running sessions).
    ArmWithMax {
        /// How long the session must stay silent after a substantive change.
        idle: Duration,
        /// The longest this watch may stay armed.
        max_wait: Duration,
    },
}

impl WatchUpdate {
    /// Decodes one read's or write's optional watch change.
    ///
    /// Zero spends the armed watch; a positive value arms a new one inside the
    /// tool's documented window.
    #[must_use]
    pub fn from_secs(secs: u32) -> Self {
        Self::from_secs_with_max(secs, None)
    }

    /// Decodes one read's or write's optional watch change with an optional
    /// Space-computed maximum wait bound.
    #[must_use]
    pub fn from_secs_with_max(secs: u32, max_secs: Option<u32>) -> Self {
        if secs == 0 {
            Self::Disarm
        } else {
            let idle = Duration::from_secs(u64::from(
                secs.clamp(MIN_WATCH_IDLE_SECS, MAX_WATCH_IDLE_SECS),
            ));
            match max_secs {
                Some(max) => Self::ArmWithMax {
                    idle,
                    max_wait: Duration::from_secs(u64::from(
                        max.clamp(MIN_WATCH_MAX_SECS, MAX_ADAPTIVE_WATCH_MAX_SECS),
                    )),
                },
                None => Self::Arm(idle),
            }
        }
    }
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

/// The read positions one caller has consumed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursors {
    /// The first stdout byte the caller has not seen.
    pub stdout: u64,
    /// The first stderr byte the caller has not seen.
    pub stderr: u64,
}

/// What one session listing answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessListReply {
    /// The sessions this Run owns on this Computer.
    pub sessions: Vec<ProcessInfo>,
    /// The Computer-wide background session limit, when the Computer reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer_background_limit: Option<usize>,
}
