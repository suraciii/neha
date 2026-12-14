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

use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::Notify;

use crate::channel::{ProcessReadView, ProcessSignal, SyncedProcessSession};

use super::LocalRuntime;
use super::process::{BoxedRead, Identity};

mod types;
pub use types::*;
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

mod session;
use session::*;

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
mod tests;

#[cfg(test)]
mod background_tests;
