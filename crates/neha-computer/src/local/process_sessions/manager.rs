//! The process manager: the registry of live sessions and the calls that
//! start, watch, write, and stop them.
//!
//! One manager owns every session a Computer's channel started, so the channel
//! ending ends them (Law 7). The session itself lives in `session.rs`; this
//! module decides who may touch it and how a call reaches it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use neha::coding_conversation::detect_coding_agent_command;
use tokio::sync::Notify;

use crate::local::coding_transcript::TranscriptActivityRegistry;

use super::*;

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

    fn background_processes_for_bot(&self, bot: &str) -> usize {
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

    fn background_processes_total(&self) -> usize {
        self.sessions
            .values()
            .filter(|session| session.is_background())
            .count()
            + self
                .starting
                .values()
                .filter(|starting| starting.is_background() && !starting.committed)
                .count()
    }

    fn sessions_for_run(&self, bot: &str, run: &str) -> usize {
        let owner = Owner { bot, run };
        self.sessions
            .values()
            .filter(|session| !session.is_background() && session.bot == bot && session.run == run)
            .count()
            + self
                .starting
                .values()
                .filter(|starting| starting.owns(owner) && !starting.committed)
                .count()
    }

    fn background_processes_for_owner(&self, bot: &str, owner_key: &str) -> usize {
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

/// Explains whether this caller can free a quota slot locally with
/// `process_stop` or whether the slots belong to other conversations/Bots.
fn quota_action_hint(stoppable_here: usize, scope_label: &str) -> String {
    if stoppable_here > 0 {
        format!(
            "{stoppable_here} in this {scope_label}; wait for one to finish or stop one here with process_stop"
        )
    } else {
        format!(
            "none in this {scope_label}, so process_stop here cannot free a slot; do not work \
             around this with shell '&'/'nohup'/'setsid'—wait for an active session to finish \
             or call schedule_wake to retry later, or ask the User to stop one in Activity -> \
             Computer"
        )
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
    pub(super) hub: Arc<EventHub>,
    /// Reads the identities of the processes this manager and its sessions own.
    #[cfg(target_os = "linux")]
    identity: crate::local::process::IdentityProbe,
    /// Set by [`shutdown`](Self::shutdown): no start may commit after the
    /// manager that would answer for it has ended.
    closed: Arc<AtomicBool>,
    /// Active transcript-producing sessions for concurrent fresh-session
    /// safety, shared with each session's tracker.
    transcript_activities: Arc<TranscriptActivityRegistry>,
    /// How many background sessions this Computer may keep across all Bots.
    max_background_per_computer: usize,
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
            #[cfg(target_os = "linux")]
            identity: Default::default(),
            closed: Arc::new(AtomicBool::new(false)),
            supervisors: Mutex::new(Vec::new()),
            unconfirmed: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            transcript_activities: TranscriptActivityRegistry::new(),
            max_background_per_computer: DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
        }
    }

    /// Sets how many background sessions this Computer may keep across all
    /// Bots. A limit below one is clamped to one.
    #[must_use]
    pub fn with_max_background_per_computer(mut self, limit: usize) -> Self {
        self.max_background_per_computer = limit.max(1);
        self
    }

    /// Starts delivering every session event to one channel.
    ///
    /// Events published while nothing read them were queued offline; they
    /// enter the returned receiver before any later event, under the hub's own
    /// lock, so the transition loses nothing and reorders nothing.
    pub fn attach_events(&self) -> tokio::sync::mpsc::UnboundedReceiver<SessionEvent> {
        self.hub.attach()
    }

    /// Makes this manager's next process identity reads answer `Unknown`.
    /// Tests only; dropping the guard resets the counter to zero.
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn fail_next_identity_queries(
        &self,
        count: usize,
    ) -> crate::local::process::IdentityQueryFailureGuard<'_> {
        self.identity.fail_next(count)
    }

    /// Arms one session's exit publish and returns its reached and release
    /// signals. Tests only.
    #[cfg(test)]
    pub(super) fn pause_exit_publish_for_test(
        &self,
        session: &str,
    ) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        self.hub.pause_exit_publish_for_test(session)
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
            SessionScope::Run(run) => {
                if registry.sessions_for_bot(bot) < MAX_SESSIONS_PER_BOT {
                    None
                } else {
                    registry.reclaim_exited_background(bot, None, now);
                    (registry.sessions_for_bot(bot) >= MAX_SESSIONS_PER_BOT).then(|| {
                        let in_run = registry.sessions_for_run(bot, run);
                        let hint = if in_run == 0 && registry.background_processes_for_bot(bot) > 0
                        {
                            "none in this Run; check process_list to see if this conversation has \
                             a background session you can stop with process_stop, or wait / ask \
                             the User to stop one in Activity -> Computer"
                                .to_owned()
                        } else {
                            quota_action_hint(in_run, "Run")
                        };
                        format!(
                            "this Bot already runs {MAX_SESSIONS_PER_BOT} sessions on this Computer ({hint})"
                        )
                    })
                }
            }
            SessionScope::Background(owner_key) => {
                let over = registry.sessions_for_bot(bot) >= MAX_SESSIONS_PER_BOT
                    || registry.background_processes_for_bot(bot) >= MAX_BACKGROUND_PER_BOT
                    || registry.background_processes_for_owner(bot, owner_key)
                        >= MAX_BACKGROUND_PER_OWNER_PER_BOT
                    || registry.background_processes_total() >= self.max_background_per_computer;
                if !over {
                    None
                } else {
                    registry.reclaim_exited_background(bot, Some(owner_key), now);
                    let in_conversation = registry.background_processes_for_owner(bot, owner_key);
                    if registry.sessions_for_bot(bot) >= MAX_SESSIONS_PER_BOT {
                        let stoppable_here = in_conversation + registry.sessions_for_run(bot, run);
                        let hint = quota_action_hint(stoppable_here, "conversation");
                        Some(format!(
                            "this Bot already runs {MAX_SESSIONS_PER_BOT} sessions on this Computer ({hint})"
                        ))
                    } else if registry.background_processes_for_bot(bot) >= MAX_BACKGROUND_PER_BOT {
                        let hint = quota_action_hint(in_conversation, "conversation");
                        Some(format!(
                            "this Bot already runs {MAX_BACKGROUND_PER_BOT} background sessions ({hint})"
                        ))
                    } else if in_conversation >= MAX_BACKGROUND_PER_OWNER_PER_BOT {
                        Some(format!(
                            "this conversation already runs {MAX_BACKGROUND_PER_OWNER_PER_BOT} background sessions on this Bot; stop one with process_stop first"
                        ))
                    } else if registry.background_processes_total()
                        >= self.max_background_per_computer
                    {
                        let hint = quota_action_hint(in_conversation, "conversation");
                        Some(format!(
                            "this Computer already runs {} background sessions across all Bots ({hint})",
                            self.max_background_per_computer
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
        let transcript = runtime
            .prepare_transcript(
                request.command,
                request.cwd,
                request.env,
                Arc::clone(&self.transcript_activities),
                &ticket.id,
            )
            .await;
        let spawned = runtime
            .spawn_session(
                request.command,
                request.cwd,
                request.pty,
                request.env,
                request.secret_files,
            )
            .await
            .map_err(|result| result.error.unwrap_or(result.output.text))?;
        let pty = spawned.pty;
        let note = spawned.note;
        // A session may only signal a leader it can name. The child handle is
        // still held here, so a leader whose identity the platform cannot read
        // is ended through that handle and the start is refused: a session
        // that could never vouch for its own process must not begin.
        #[cfg(target_os = "linux")]
        let start_time = match self.identity.read(spawned.pid) {
            crate::local::process::Identity::Live(start_time) => Some(start_time),
            crate::local::process::Identity::Gone | crate::local::process::Identity::Unknown => {
                spawned.wait.refuse().await;
                return Err(UNIDENTIFIED.to_owned());
            }
        };
        #[cfg(target_os = "macos")]
        let birth = match neha_sandbox::darwin_process::birth(spawned.pid) {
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
        let spill_target = spill_guard(request.env, request.secret_files)
            .map(|guard| SpillTarget::for_runtime(runtime, guard));
        let spill_stem = spill_target
            .as_ref()
            .map(|_| format!("proc-{}", neha::id::Id::new()));
        let stdout_ring = Ring::with_spill(
            spill_target
                .clone()
                .zip(spill_stem.as_deref())
                .map(|(target, stem)| OutputSpill::new(target, stem, "stdout")),
        );
        let stderr_ring = Ring::with_spill(
            spill_target
                .zip(spill_stem.as_deref())
                .map(|(target, stem)| OutputSpill::new(target, stem, "stderr")),
        );
        let session = Arc::new(Session {
            id: ticket.id.clone(),
            bot: request.bot.to_owned(),
            run: request.run.to_owned(),
            agent: detect_coding_agent_command(request.command),
            transcript,
            command: request.command.to_owned(),
            stdin_head: Mutex::new(StdinHead::default()),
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
            answer_lock: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(unix)]
            pid: spawned.pid,
            #[cfg(target_os = "linux")]
            identity: self.identity.clone(),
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
                stdout: stdout_ring,
                stderr: stderr_ring,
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
            #[cfg(windows)]
            pseudo_console: Mutex::new(spawned.windows_pty),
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
                #[allow(unsafe_code)]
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
        #[cfg(windows)]
        {
            if let Some(writer) = spawned.windows_terminal_in {
                let mut input = session.input.lock().await;
                if session.require_live().is_ok() {
                    *input = Some(SessionInput::WindowsTerminal(Arc::new(writer)));
                }
            }
            if let Some(reader) = spawned.windows_terminal_out {
                pumps.push(tokio::spawn(pump_windows_terminal(
                    reader,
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
    #[cfg(any(test, feature = "test-support"))]
    pub fn starts_in_flight(&self) -> usize {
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
    /// `view` selects the raw streams, the rendered terminal, or the coding
    /// agent's natural-language conversation. A screen or conversation read
    /// touches no cursor: it answers the snapshot now and leaves the stream
    /// boundary exactly where it was. A read may also arm or spend a one-shot
    /// watch in the same call.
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
                return Err(match view {
                    ProcessReadView::Conversation => {
                        "a conversation read is a snapshot and does not wait for exit; read the stream to wait"
                            .to_owned()
                    }
                    ProcessReadView::Screen | ProcessReadView::Stream => {
                        "a screen read shows the screen now and does not wait for exit; read the stream to wait"
                            .to_owned()
                    }
                });
            }
            let mut reply = match view {
                ProcessReadView::Screen => session.screen_reply()?,
                ProcessReadView::Conversation => session.conversation_reply().await?,
                ProcessReadView::Stream => unreachable!("a stream view waits above"),
            };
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
        match view {
            ProcessReadView::Stream => session.peek_reply(),
            ProcessReadView::Screen => session.screen_reply(),
            ProcessReadView::Conversation => session.conversation_reply().await,
        }
    }

    /// Reads one session's natural-language coding conversation turn.
    ///
    /// The turn is reduced from the whole retained stream in the Computer, so
    /// only the prompt, reply paragraphs, state, and live status cross the
    /// wire. A session driven by no recognized coding agent answers `Ok(None)`;
    /// an unknown or foreign session is refused with the manager's usual
    /// "this Computer has no session" message.
    pub async fn conversation<'a>(
        &self,
        owner: impl Into<SessionOwner<'a>>,
        session: &str,
    ) -> Result<Option<CodingConversationTurn>, String> {
        let session = self.session(owner.into(), session)?;
        session.conversation_turn().await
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
            conversation: None,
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
        ProcessListReply {
            sessions,
            computer_background_limit: Some(self.max_background_per_computer),
        }
    }

    /// Lists every background session this Computer still holds.
    ///
    /// A reconnect compares this with the sessions the Space remembers, and a
    /// session the Space stopped waiting for can still be read afterwards.
    pub fn background_processes(&self) -> Vec<ProcessInfo> {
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

    /// Whether a Run still owns work here: a Run-bound session is live or a
    /// Run-bound start is in flight.
    ///
    /// Background sessions outlive their Run and do not count. A self-update
    /// waits for this to clear instead of ending the Run's processes.
    #[must_use]
    pub fn run_bound_active(&self) -> bool {
        let registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        registry
            .starting
            .values()
            .any(|start| !start.is_background())
            || registry
                .sessions
                .values()
                .any(|session| !session.is_background() && !session.exited())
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
    pub(super) fn session(
        &self,
        owner: SessionOwner<'_>,
        id: &str,
    ) -> Result<Arc<Session>, String> {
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
    pub fn request_stop<'a>(&self, owner: impl Into<SessionOwner<'a>>, session: &str) {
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
    pub async fn answer_guard<'a>(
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
